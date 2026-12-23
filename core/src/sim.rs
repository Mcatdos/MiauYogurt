//! MLS-MPM 3D con material viscoplástico Herschel-Bulkley
//! (umbral de fluencia + adelgazamiento por cizalla), al estilo de
//! Yue et al. 2015 "Continuum Foam". Estado por partícula: J (volumen)
//! y be_bar (deformación elástica isocórica), sin SVD.
//!
//! Rejilla densa en memoria pero recorrida por bloques activos de 4³ nodos:
//! el costo por subpaso depende de cuánto material hay, no del dominio.
//!
//! Colisiones: cada partícula consulta la malla real (punto más cercano exacto,
//! con signo correcto en aristas y vértices) y la pared se trata como un espejo:
//! la partícula no intercambia nada con los nodos del otro lado y su reflejo
//! completa lo que falta. Así el material reposa pegado a la cara sea cual sea la
//! celda, los bordes son los de la malla y las paredes delgadas no dejan pasar.
//!
//! Varios fluidos: cada fuente puede llevar su propio material. Comparten la
//! rejilla, así que se empujan y arrastran entre sí; si además hay difusión, se
//! mezclan (la viscosidad se mezcla en escala logarítmica, el resto lineal).

use crate::fields::Fields;
use crate::foam::{Foam, FoamParams};
use crate::mesh::{flip_all, signed_volume, Lattice, RasterOpts, Rng, Sdf, Surface, Tri};
use glam::{Mat3, Mat3A, Mat4, Vec3, Vec4};
use rayon::prelude::*;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// Petición de detener la simulación (se revisa en cada subpaso).
pub static CANCEL: AtomicBool = AtomicBool::new(false);
/// Avance del cuadro en curso, en milésimas.
pub static PROGRESS: AtomicU32 = AtomicU32::new(0);

/// Fluidos distintos que puede haber en una simulación.
pub const NMAT: usize = 4;

/// Material de un fluido.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Material {
    pub density: f32,       // kg/m³
    pub shear_modulus: f32, // Pa   (elasticidad: qué tanto "rebota" antes de fluir)
    pub yield_stress: f32,  // Pa   (umbral en cizalla: debajo de esto se queda quieto)
    pub consistency: f32,   // Pa·s^n (K: viscosidad; con n = 1 y umbral 0 es la viscosidad newtoniana)
    pub flow_index: f32,    // n < 1 => se adelgaza al fluir
    pub relax_time: f32,    // s: libera la tensión elástica atrapada (0 = nunca)
    pub cohesion: f32,      // 0..1 tensión permitida (hilos)
    pub friction: f32,      // Coulomb en colisionadores
    pub stickiness: f32,    // 0..1 arrastre tangencial (deja residuo)
    pub adhesion: f32,      // 0..1 resistencia a despegarse
    /// 0 = APIC puro (amortiguado, ideal para cremas); hacia 1 conserva la velocidad
    /// propia de cada partícula (FLIP): salpicaduras y olas que duran, para agua.
    pub flip: f32,
    pub color: [f32; 3],
}

#[derive(Clone, Copy, Debug)]
pub struct Params {
    // material del fluido principal (el número 0)
    pub density: f32,
    pub shear_modulus: f32,
    pub yield_stress: f32,
    pub consistency: f32,
    pub flow_index: f32,
    pub friction: f32,
    pub stickiness: f32,
    pub adhesion: f32,
    pub cohesion: f32,
    pub relax_time: f32,
    pub flip: f32,
    pub color: [f32; 3],
    // globales
    pub sound_speed: f32, // m/s  (compresibilidad numérica, valor máximo)
    pub gravity: Vec3,
    pub cfl: f32,
    pub bulk_damping: f32, // 0..1 amortiguación de impactos
    pub surface_tension: f32, // N/m (agua ≈ 0.07)
    /// Celda de referencia (m) para las capas de contacto con los colisionadores.
    /// 0 = la celda de esta simulación. La vista previa pasa aquí la celda del
    /// horneado final para que la capa pegada mida lo mismo en las dos.
    pub ref_dx: f32,
    /// Baja sola la velocidad del sonido cuando el material está poco comprimido
    /// (menos subpasos en flujos lentos y capas delgadas).
    pub adaptive_sound: bool,
    /// Conservación de volumen: tiempo (s) en que la presión de cada partícula se
    /// corrige hacia la densidad real que hay a su alrededor. 0 = apagado.
    /// Evita que el agua "engorde" al salpicar o se apelmace contra las paredes.
    pub volume_time: f32,
    /// Difusión entre fluidos distintos (m²/s). 0 = no se mezclan (aceite y agua).
    pub diffusion: f32,
    /// A qué distancia de la cara se quedan las partículas, en separaciones entre
    /// partículas (0.5 = medio hueco: la malla del fluido toca la cara).
    pub skin: f32,
    /// Ruido en la velocidad de lo emitido (fracción; 0 = nada). Rompe la simetría perfecta.
    pub noise: f32,
    /// Confinamiento de vorticidad (0 = apagado; 0.2–0.5 en agua): devuelve los remolinos
    /// pequeños que la rejilla amortigua.
    pub vorticity: f32,
}

impl Default for Params {
    fn default() -> Self {
        Params {
            density: 1050.0,
            shear_modulus: 1000.0,
            yield_stress: 35.0,
            consistency: 12.0,
            flow_index: 0.45,
            friction: 0.6,
            stickiness: 0.85,
            adhesion: 0.5,
            cohesion: 0.5,
            relax_time: 0.3,
            flip: 0.0,
            color: [0.86, 0.84, 0.79],
            sound_speed: 6.0,
            gravity: Vec3::new(0.0, 0.0, -9.81),
            cfl: 0.4,
            bulk_damping: 0.8,
            surface_tension: 0.0,
            ref_dx: 0.0,
            adaptive_sound: true,
            volume_time: 0.0,
            diffusion: 0.0,
            skin: 0.5,
            noise: 0.0,
            vorticity: 0.0,
        }
    }
}

impl Params {
    /// Para los ejemplos y pruebas: sobrescribe campos con variables de entorno
    /// (Y, K, N, MU, CS, AD, ST, CO, FR, RX, BD, GAMMA, REFDX, ADAPT, CFL, FLIP, VOLT, DIFF, SKIN, RHO).
    pub fn env(mut self) -> Self {
        let get = |k: &str| std::env::var(k).ok().and_then(|v| v.parse::<f32>().ok());
        if let Some(v) = get("Y") { self.yield_stress = v }
        if let Some(v) = get("K") { self.consistency = v }
        if let Some(v) = get("N") { self.flow_index = v }
        if let Some(v) = get("MU") { self.shear_modulus = v }
        if let Some(v) = get("CS") { self.sound_speed = v }
        if let Some(v) = get("AD") { self.adhesion = v }
        if let Some(v) = get("ST") { self.stickiness = v }
        if let Some(v) = get("CO") { self.cohesion = v }
        if let Some(v) = get("FR") { self.friction = v }
        if let Some(v) = get("RX") { self.relax_time = v }
        if let Some(v) = get("BD") { self.bulk_damping = v }
        if let Some(v) = get("GAMMA") { self.surface_tension = v }
        if let Some(v) = get("REFDX") { self.ref_dx = v }
        if let Some(v) = get("ADAPT") { self.adaptive_sound = v != 0.0 }
        if let Some(v) = get("CFL") { self.cfl = v }
        if let Some(v) = get("FLIP") { self.flip = v }
        if let Some(v) = get("VORT") { self.vorticity = v }
        if let Some(v) = get("NOISE") { self.noise = v }
        if let Some(v) = get("VOLT") { self.volume_time = v }
        if let Some(v) = get("DIFF") { self.diffusion = v }
        if let Some(v) = get("SKIN") { self.skin = v }
        if let Some(v) = get("RHO") { self.density = v }
        self
    }

    /// Agua: newtoniana, sin pegado, con salpicadura viva y volumen conservado.
    pub fn water() -> Self {
        Params {
            yield_stress: 0.0, consistency: 0.001, flow_index: 1.0, shear_modulus: 1000.0, density: 1000.0,
            adhesion: 0.0, stickiness: 0.0, cohesion: 0.0, friction: 0.0, relax_time: 0.0,
            flip: 0.5, color: [0.25, 0.55, 0.85], bulk_damping: 0.15, volume_time: 0.05, ..Params::default()
        }
    }

    pub fn material(&self) -> Material {
        Material {
            density: self.density, shear_modulus: self.shear_modulus, yield_stress: self.yield_stress,
            consistency: self.consistency, flow_index: self.flow_index, relax_time: self.relax_time,
            cohesion: self.cohesion, friction: self.friction, stickiness: self.stickiness,
            adhesion: self.adhesion, flip: self.flip, color: self.color,
        }
    }
}

/// Material ya preparado para los bucles (por fluido, o mezclado por partícula).
#[derive(Clone, Copy, Default)]
struct PM {
    rho: f32,
    mu: f32,
    ys: f32,
    k: f32,
    n: f32,
    /// factor de relajación elástica de este subpaso
    relaxf: f32,
    coh: f32,
    /// ritmo de estiramiento que aguanta la cohesión (depende de n)
    ten_rate: f32,
    flip: f32,
    lnk: f32,
}

#[derive(Clone, Copy)]
pub struct Particle {
    pub x: Vec3,
    pub v: Vec3,
    pub c: Mat3,
    pub be: Mat3,
    pub j: f32,
    /// fracción de cada fluido en esta partícula (suma 1)
    pub mix: Vec4,
    /// fluido dominante
    pub mat: u8,
    /// un solo fluido (sin mezclar)
    pub pure: bool,
    pub id: u32,
    /// contacto con el colisionador más cercano al final del subpaso anterior:
    /// normal (cero si no hay), distancia a la cara y velocidad de la superficie
    pub cn: Vec3,
    pub cd: f32,
    pub cv: Vec3,
    /// agarre de esa cara a lo largo de la superficie: 0 resbala, 1 no desliza
    pub cb: f32,
    /// otras caras cercanas con otra orientación (rincones): normal y distancia.
    /// Distancia infinita = no hay.
    pub c2n: Vec3,
    pub c2d: f32,
    pub c3n: Vec3,
    pub c3d: f32,
    /// triángulo de cada contacto (para empezar por él la próxima búsqueda);
    /// el bit alto marca la superficie animada
    pub ctri: [u32; 3],
}

pub struct Source {
    /// Puntos en el espacio local del objeto (`pose0` los lleva al mundo del muestreo).
    pub points: Vec<Vec3>,
    cells: Vec<u32>,
    /// punto (en el espacio de muestreo) de cada celda de la red; NaN si no tiene
    cell_pt: Vec<Vec3>,
    lat: Lattice,
    pose0: Mat4,
    occ: Vec<u64>,
    /// centro de la fuente en espacio local
    center: Vec3,
    pub vel: Vec3,
    pub start: i32,
    pub end: i32,
    pub inflow: bool,
    pub done: bool,
    pub animated: bool,
    pub poses: BTreeMap<i32, Mat4>,
    /// Dirección de disparo (local si `animated`, mundo si no). Cero = sin disparo.
    pub dir: Vec3,
    pub speed: f32,
    pub spread: f32,  // radianes (medio ángulo del cono)
    pub inherit: f32, // fracción de la velocidad del objeto que hereda
    /// fluido que sale de esta fuente
    pub mat: u8,
}

/// Propiedades por colisionador. Valores negativos = usar los del fluido.
#[derive(Clone, Copy, Debug)]
pub struct ColProps {
    pub margin: f32,     // m: + engorda la colisión, - la encoge
    pub friction: f32,
    pub stickiness: f32,
    pub adhesion: f32,
    pub narrow: bool,    // abertura estrecha: casi sin pegado
}

impl Default for ColProps {
    fn default() -> Self {
        ColProps { margin: 0.0, friction: -1.0, stickiness: -1.0, adhesion: -1.0, narrow: false }
    }
}

/// Factores ya resueltos para un subpaso (por colisionador y fluido).
#[derive(Clone, Copy, Default)]
struct ColF {
    /// agarre de la pared (pegajosidad): 0 resbala, 1 no desliza
    slip: f32,
    fr: f32,
    /// multiplicador de la tracción de pared (0 = desliza libre, infinito = no desliza)
    wall: f32,
    adh: f32,
    adh_acc: f32,
    /// cuánto retiene a la capa que la toca cuando el resto tira de ella (0..1)
    hold: f32,
}

/// Colisionador fijo ya rasterizado.
struct StaticCol {
    props: ColProps,
    thin: bool,
}

/// Colisionador animado. Deformable: una pose (triángulos en mundo) por cuadro.
/// Rígido: triángulos locales + una matriz por cuadro (mucha menos memoria).
pub struct Mover {
    pub poses: BTreeMap<i32, Vec<Tri>>,
    base: Option<Vec<Tri>>,
    mats: BTreeMap<i32, Mat4>,
    pub thin: bool,
    pub props: ColProps,
    flip: Option<bool>,
    /// poses del cuadro en curso (inicio y fin) y si se mueve en él
    cur_a: Vec<Tri>,
    cur_b: Vec<Tri>,
    cur_vmax: f32,
    /// triángulos que ocupa en la superficie dinámica
    range: std::ops::Range<usize>,
}

/// Contacto de una partícula con la malla más cercana.
#[derive(Clone, Copy)]
struct Contact {
    /// distancia a la cara (negativa dentro de un sólido), ya con el margen
    d: f32,
    n: Vec3,
    vc: Vec3,
    /// índice en la tabla de factores (fijos primero, luego animados)
    ci: u16,
    /// triángulo (bit alto = superficie animada)
    tri: u32,
    /// lámina de dos lados (sin interior)
    thin: bool,
}

/// Valor del cuadro (o el anterior más cercano) y el del siguiente.
fn pose_pair<T>(m: &BTreeMap<i32, T>, frame: i32) -> Option<(&T, &T)> {
    let a = m.range(..=frame).next_back().or_else(|| m.iter().next()).map(|(_, v)| v)?;
    let b = m.get(&(frame + 1)).unwrap_or(a);
    Some((a, b))
}

pub struct Sim {
    pub p: Params,
    pub origin: Vec3,
    pub dx: f32,
    /// nodos reservados por eje (múltiplo de 4)
    pub dims: [usize; 3],
    /// nodos lógicos por eje (el dominio pedido + márgenes)
    lim: [usize; 3],
    nb: [usize; 3],
    pub parts: Vec<Particle>,
    pub mats: Vec<Material>,
    grid: Vec<Vec4>, // xyz = momento -> velocidad, w = masa
    /// normal de la superficie libre (xyz) y |∇c| (w) en cada nodo; solo con tensión superficial
    nrm: Vec<Vec4>,
    /// vorticidad por nodo (confinamiento): ω y |ω|
    vort: Vec<Vec4>,
    /// xyz = cambio de velocidad del nodo en el subpaso (FLIP), w = partículas por nodo
    /// (ocupación, para conservar volumen). Solo si algún fluido lo usa.
    aux: Vec<Vec4>,
    /// fracciones de cada fluido en los nodos (solo si hay mezcla)
    cgrid: Vec<Vec4>,
    sdf: Sdf,
    stat: Surface,
    pending: Vec<(Vec<Tri>, bool)>,
    statics: Vec<StaticCol>,
    built: bool,
    dyn_sdf: Option<Sdf>,
    dynsurf: Surface,
    dyn_sig: Vec<usize>,
    dyn_alpha: f32,
    dyn_valid: bool,
    dyn_fresh: bool,
    pub movers: Vec<Mover>,
    /// margen positivo más grande entre los colisionadores
    mmax: f32,
    rng: Rng,
    pub sources: Vec<Source>,
    pvol: f32,
    seed: u64,
    next_id: u32,
    // orden por bloques
    keys: Vec<u32>,
    order: Vec<u32>,
    boff: Vec<u32>,
    pblocks: [Vec<u32>; 8],
    bflag: Vec<u8>,
    active: Vec<u32>,
    scratch: Vec<Particle>,
    since_sort: u32,
    emit_travel: f32,
    pub last_substeps: u32,
    cur_cs: f32,
    /// presión/densidad más alta del último subpaso
    pmax: f32,
    mix_dt: f32,
    tick: u32,
    /// campos de control (fuerzas, guías) hechos con Geometry Nodes
    pub fields: Fields,
    /// espuma, rocío y burbujas
    pub foam: Foam,
    /// tiempos acumulados (s): orden, P2G, rejilla, G2P, colisionadores, emisión, mezcla, espuma
    pub prof: [f64; 8],
    /// 0 = MPM (el de siempre), 1 = SPH con salva
    pub backend: u8,
    #[cfg(feature = "salva")]
    salva: Option<salva::SalvaState>,
}

#[cfg(feature = "salva")]
#[path = "salva_alt.rs"]
mod salva;

const B: usize = 4; // lado del bloque en nodos (>= 3 para que dos bloques alternos no se pisen)
const MARGIN: usize = 3;
const SORT_EVERY: u32 = 24;
/// partículas por nodo a densidad de reposo (8 por celda)
const REST_OCC: f32 = 8.0;

struct GridPtr(*mut Vec4);
unsafe impl Send for GridPtr {}
unsafe impl Sync for GridPtr {}

impl Sim {
    pub fn new(origin: Vec3, size: Vec3, res: usize, p: Params) -> Self {
        let dx = size.max_element() / res as f32;
        let cells = (size / dx).ceil();
        let lim = [
            cells.x as usize + 1 + 2 * MARGIN,
            cells.y as usize + 1 + 2 * MARGIN,
            cells.z as usize + 1 + 2 * MARGIN,
        ];
        let dims = [lim[0].div_ceil(B) * B, lim[1].div_ceil(B) * B, lim[2].div_ceil(B) * B];
        let nb = [dims[0] / B, dims[1] / B, dims[2] / B];
        let origin = origin - Vec3::splat(MARGIN as f32 * dx);
        let n = dims[0] * dims[1] * dims[2];
        let pvol = (dx * 0.5).powi(3);
        Sim {
            p,
            origin,
            dx,
            dims,
            lim,
            nb,
            parts: Vec::new(),
            mats: vec![p.material()],
            grid: vec![Vec4::ZERO; n],
            nrm: if p.surface_tension > 0.0 { vec![Vec4::ZERO; n] } else { Vec::new() },
            vort: if p.vorticity > 0.0 { vec![Vec4::ZERO; n] } else { Vec::new() },
            aux: Vec::new(),
            cgrid: Vec::new(),
            sdf: Sdf::empty(n),
            stat: Surface::default(),
            pending: Vec::new(),
            statics: Vec::new(),
            built: false,
            dyn_sdf: None,
            dynsurf: Surface::default(),
            dyn_sig: Vec::new(),
            dyn_alpha: 0.0,
            dyn_valid: false,
            dyn_fresh: false,
            movers: Vec::new(),
            mmax: 0.0,
            rng: Rng(0x2545F4914F6CDD1D),
            sources: Vec::new(),
            pvol,
            seed: 0x9E3779B97F4A7C15,
            next_id: 0,
            keys: Vec::new(),
            order: Vec::new(),
            boff: vec![0; nb[0] * nb[1] * nb[2] + 1],
            pblocks: Default::default(),
            bflag: vec![0; nb[0] * nb[1] * nb[2]],
            active: Vec::new(),
            scratch: Vec::new(),
            since_sort: SORT_EVERY,
            emit_travel: 0.0,
            last_substeps: 0,
            cur_cs: p.sound_speed,
            pmax: f32::INFINITY,
            mix_dt: 0.0,
            tick: 0,
            fields: Fields::default(),
            foam: Foam::default(),
            prof: [0.0; 8],
            backend: 0,
            #[cfg(feature = "salva")]
            salva: None,

        }
    }

    /// Celda de referencia para las capas de contacto.
    #[inline]
    fn rdx(&self) -> f32 {
        if self.p.ref_dx > 0.0 { self.p.ref_dx.min(self.dx) } else { self.dx }
    }

    /// Distancia a la cara a la que reposan las partículas.
    #[inline]
    fn skin(&self) -> f32 {
        self.p.skin.clamp(0.1, 2.0) * 0.5 * self.dx
    }

    /// Registra un fluido (o devuelve el que ya es igual). Error si no caben más.
    pub fn add_material(&mut self, m: Material) -> Result<usize, String> {
        if let Some(i) = self.mats.iter().position(|x| *x == m) {
            return Ok(i);
        }
        if self.mats.len() >= NMAT {
            return Err(format!("Solo caben {NMAT} fluidos distintos en una simulación"));
        }
        self.mats.push(m);
        Ok(self.mats.len() - 1)
    }

    /// Activa la espuma (rocío, espuma y burbujas) con estos ajustes.
    pub fn set_foam(&mut self, fp: FoamParams) {
        self.foam.p = fp;
    }

    /// Los colisionadores se rasterizan al primer cuadro. `closed`: malla con
    /// volumen (tiene dentro y fuera). Si no, es una lámina de dos lados.
    pub fn add_collider(&mut self, tris: &[Tri], closed: bool, props: ColProps) -> usize {
        self.pending.push((tris.to_vec(), closed));
        self.statics.push(StaticCol { props, thin: !closed });
        self.statics.len() - 1
    }

    pub fn add_mover(&mut self, thin: bool, props: ColProps) -> usize {
        if self.dyn_sdf.is_none() {
            self.dyn_sdf = Some(Sdf::empty_dynamic(self.grid.len()));
        }
        self.movers.push(Mover { poses: BTreeMap::new(), base: None, mats: BTreeMap::new(), thin, props,
                                 flip: None, cur_a: Vec::new(), cur_b: Vec::new(), cur_vmax: 0.0, range: 0..0 });
        self.movers.len() - 1
    }

    /// Colisionador animado rígido: triángulos en espacio local + `set_mover_matrix` por cuadro.
    pub fn add_rigid_mover(&mut self, local_tris: Vec<Tri>, thin: bool, props: ColProps) -> usize {
        let id = self.add_mover(thin, props);
        self.movers[id].base = Some(local_tris);
        id
    }

    fn resolve(&self, pr: &ColProps, m: &Material, dt: f32) -> ColF {
        let pick = |v: f32, g: f32| if v >= 0.0 { v } else { g };
        let (mut fr, mut st, mut ad) = (pick(pr.friction, m.friction), pick(pr.stickiness, m.stickiness), pick(pr.adhesion, m.adhesion));
        if pr.narrow {
            // en aberturas estrechas el pegado tapa el paso: casi deslizante
            fr = fr.min(0.15);
            st = st.min(0.15);
            ad = ad.min(0.05);
        }
        let wall = if st >= 0.999 { f32::INFINITY } else { st.max(0.0) / (1.0 - st.max(0.0)) };
        let ad01 = ad.clamp(0.0, 1.0);
        ColF { slip: st.clamp(0.0, 1.0), fr, wall, adh: sk(ad, dt), adh_acc: ad * 35.0, hold: 1.0 - (1.0 - ad01).powi(3) }
    }

    pub fn set_mover_pose(&mut self, id: usize, frame: i32, tris: Vec<Tri>) {
        if let Some(m) = self.movers.get_mut(id) {
            m.poses.insert(frame, tris);
        }
    }

    pub fn set_mover_matrix(&mut self, id: usize, frame: i32, mat: Mat4) {
        if let Some(m) = self.movers.get_mut(id) {
            m.mats.insert(frame, mat);
        }
    }

    fn raster_opts(&self, pr: &ColProps, thin: bool) -> RasterOpts {
        RasterOpts { origin: self.origin, dx: self.dx, dims: self.dims, band: 3.0 * self.dx,
                     margin: pr.margin, thin, narrow: pr.narrow }
    }

    fn build_colliders(&mut self) {
        if self.built {
            return;
        }
        self.built = true;
        let mut ranges = Vec::new();
        for (i, (mut t, closed)) in std::mem::take(&mut self.pending).into_iter().enumerate() {
            if closed && signed_volume(&t) < 0.0 {
                flip_all(&mut t);
            }
            ranges.push(self.stat.add(&t, i as u16));
        }
        self.stat.update_normals();
        self.stat.build_bvh();
        for (i, r) in ranges.into_iter().enumerate() {
            let o = self.raster_opts(&self.statics[i].props, self.statics[i].thin);
            self.sdf.raster(&self.stat, r, o);
        }
        self.mmax = self.statics.iter().map(|s| s.props.margin).chain(self.movers.iter().map(|m| m.props.margin)).fold(0.0, f32::max);
    }

    /// Prepara las poses de inicio y fin de cuadro de cada colisionador animado.
    fn prepare_movers(&mut self, frame: i32, frame_dt: f32) {
        for m in self.movers.iter_mut() {
            m.cur_a.clear();
            m.cur_b.clear();
            if let Some(base) = &m.base {
                if let Some((ma, mb)) = pose_pair(&m.mats, frame) {
                    let tf = |mm: &Mat4, out: &mut Vec<Tri>| {
                        out.extend(base.iter().map(|t| [mm.transform_point3(t[0]), mm.transform_point3(t[1]), mm.transform_point3(t[2])]));
                    };
                    tf(ma, &mut m.cur_a);
                    if ma == mb { m.cur_b.extend_from_slice(&m.cur_a) } else { tf(mb, &mut m.cur_b) }
                }
                // las matrices pesan poco: se conservan
            } else {
                if let Some((a, b)) = pose_pair(&m.poses, frame) {
                    m.cur_a.extend_from_slice(a);
                    if a.len() == b.len() { m.cur_b.extend_from_slice(b) } else { m.cur_b.extend_from_slice(a) }
                }
                // las poses ya usadas no se vuelven a necesitar: liberar memoria
                let keep = m.poses.range(..=frame).next_back().map(|(k, _)| *k).unwrap_or(frame);
                m.poses.retain(|k, _| *k >= keep);
            }
            if m.flip.is_none() && !m.thin && !m.cur_a.is_empty() {
                m.flip = Some(signed_volume(&m.cur_a) < 0.0);
            }
            if m.flip == Some(true) {
                flip_all(&mut m.cur_a);
                flip_all(&mut m.cur_b);
            }
            let mut vmax: f32 = 0.0;
            for (ta, tb) in m.cur_a.iter().zip(&m.cur_b) {
                for k in 0..3 {
                    vmax = vmax.max((tb[k] - ta[k]).length_squared());
                }
            }
            m.cur_vmax = vmax.sqrt() / frame_dt;
        }
        // la topología de la superficie animada solo se rehace si cambió el número de triángulos
        let sig: Vec<usize> = self.movers.iter().map(|m| m.cur_a.len()).collect();
        if sig != self.dyn_sig {
            self.dynsurf.clear();
            for (mi, m) in self.movers.iter_mut().enumerate() {
                m.range = self.dynsurf.add(&m.cur_a, mi as u16);
            }
            self.dynsurf.vels = vec![[Vec3::ZERO; 3]; self.dynsurf.tris.len()];
            self.dyn_sig = sig;
        }
        self.dyn_valid = false;
        self.dyn_fresh = true;
    }

    /// Reconstruye los colisionadores animados en el instante `alpha` del cuadro,
    /// solo si se movieron lo suficiente desde la última vez. Devuelve su velocidad máxima.
    fn build_dynamic(&mut self, alpha: f32, frame_dt: f32) -> f32 {
        let vmax = self.movers.iter().map(|m| m.cur_vmax).fold(0.0, f32::max);
        if self.dyn_sdf.is_none() {
            return 0.0;
        }
        // entre reconstrucciones la superficie se retrasa como mucho 0.08 celdas
        if self.dyn_valid && vmax * (alpha - self.dyn_alpha).abs() * frame_dt < 0.08 * self.dx {
            return vmax;
        }
        let Some(mut dsdf) = self.dyn_sdf.take() else { return 0.0 };
        dsdf.clear();
        for m in &self.movers {
            for (i, (ta, tb)) in m.cur_a.iter().zip(&m.cur_b).enumerate() {
                let gi = m.range.start + i;
                for k in 0..3 {
                    self.dynsurf.tris[gi][k] = ta[k].lerp(tb[k], alpha);
                    self.dynsurf.vels[gi][k] = (tb[k] - ta[k]) / frame_dt;
                }
            }
        }
        self.dynsurf.update_normals();
        if self.dyn_fresh {
            self.dynsurf.build_bvh();
            self.dyn_fresh = false;
        } else {
            self.dynsurf.refit_bvh();
        }
        for m in &self.movers {
            let o = self.raster_opts(&m.props, m.thin);
            dsdf.raster(&self.dynsurf, m.range.clone(), o);
        }
        self.dyn_sdf = Some(dsdf);
        self.dyn_alpha = alpha;
        self.dyn_valid = true;
        vmax
    }

    /// `pose`: matriz mundo del objeto al momento de muestrear (fuente animada).
    #[allow(clippy::too_many_arguments)]
    pub fn add_source(&mut self, tris: &[Tri], vel: Vec3, start: i32, end: i32, inflow: bool,
                      pose: Option<Mat4>, dir: Vec3, speed: f32, spread: f32, inherit: f32) -> usize {
        self.seed = self.seed.wrapping_add(0x632BE59BD9B4E019);
        // el SPH necesita la red exacta: con desorden quedan parejas muy juntas y la presión explota
        // MPM: posición al azar dentro de su subcelda (sin red visible)
        let jitter = if self.backend == 1 { 0.0 } else { 1.0 };
        let (pts, cells, lat) = crate::mesh::sample_lattice_j(tris, self.dx * 0.5, self.seed, jitter);
        let animated = pose.is_some();
        let pose0 = pose.unwrap_or(Mat4::IDENTITY);
        let inv = pose0.inverse();
        let (mut points, mut pcells) = (Vec::with_capacity(pts.len()), Vec::with_capacity(pts.len()));
        for (x, c) in pts.into_iter().zip(cells) {
            if animated || self.inside_domain(x) {
                points.push(inv.transform_point3(x));
                pcells.push(c);
            }
        }
        let mut cell_pt = vec![Vec3::NAN; lat.n[0] * lat.n[1] * lat.n[2]];
        for (pl, &c) in points.iter().zip(&pcells) {
            // el grifo emite en cualquier punto de la celda: el hueco se mide desde su centro
            // (nada dentro de la celda queda a más de 0.87 separaciones)
            cell_pt[c as usize] = if inflow && self.backend != 1 {
                let c = c as usize;
                let g = Vec3::new((c / (lat.n[1] * lat.n[2])) as f32, (c / lat.n[2] % lat.n[1]) as f32, (c % lat.n[2]) as f32);
                lat.lo + (g + Vec3::splat(0.5)) * lat.h
            } else {
                pose0.transform_point3(*pl)
            };
        }
        let center = if points.is_empty() { Vec3::ZERO } else { points.iter().copied().sum::<Vec3>() / points.len() as f32 };
        let mut poses = BTreeMap::new();
        if let Some(m) = pose {
            poses.insert(start, m);
        }
        let dir = if dir.length_squared() > 1e-12 { dir.normalize() } else { Vec3::ZERO };
        let nocc = (lat.n[0] * lat.n[1] * lat.n[2]).div_ceil(64);
        self.sources.push(Source { points, cells: pcells, cell_pt, lat, pose0, occ: vec![0; nocc], center, vel, start, end, inflow,
                                   done: false, animated, poses, dir, speed, spread, inherit, mat: 0 });
        self.sources.len() - 1
    }

    /// Fluido que sale de una fuente (índice devuelto por `add_material`).
    pub fn set_source_fluid(&mut self, id: usize, mat: usize) {
        if let Some(s) = self.sources.get_mut(id) {
            s.mat = mat.min(self.mats.len() - 1) as u8;
        }
    }

    /// Atajo: el fluido principal con la viscosidad (K) y el umbral multiplicados.
    pub fn set_source_material(&mut self, id: usize, visc_mul: f32, yield_mul: f32) {
        if (visc_mul - 1.0).abs() < 1e-6 && (yield_mul - 1.0).abs() < 1e-6 {
            return;
        }
        let mut m = self.mats[0];
        m.consistency = (m.consistency * visc_mul.max(0.0)).max(1e-6);
        m.yield_stress *= yield_mul.max(0.0);
        if let Ok(i) = self.add_material(m) {
            self.set_source_fluid(id, i);
        }
    }

    pub fn set_source_pose(&mut self, id: usize, frame: i32, m: Mat4) {
        if let Some(s) = self.sources.get_mut(id) {
            s.poses.insert(frame, m);
        }
    }

    fn inside_domain(&self, x: Vec3) -> bool {
        let g = (x - self.origin) / self.dx;
        let m = MARGIN as f32;
        g.x >= m && g.y >= m && g.z >= m
            && g.x <= (self.lim[0] - 1 - MARGIN) as f32
            && g.y <= (self.lim[1] - 1 - MARGIN) as f32
            && g.z <= (self.lim[2] - 1 - MARGIN) as f32
    }

    fn node_of(&self, x: Vec3) -> usize {
        node_of(x, self.origin, 1.0 / self.dx, self.dims)
    }

    /// Emite partículas. Las fuentes de flujo mantienen su volumen lleno a densidad
    /// de reposo: un punto de la red solo emite si su celda de la red está vacía.
    fn emit(&mut self, frame: i32, alpha: f32, frame_dt: f32, first: bool) {
        // el SPH (salva) no aguanta partículas a menos de una separación de las paredes
        let thr = if self.backend == 1 { (0.9 * self.skin()).max(0.45 * self.dx) } else { 0.9 * self.skin() };
        let mut rng = Rng(self.rng.0);
        let mut new: Vec<Particle> = Vec::new();
        let mut srcs = std::mem::take(&mut self.sources);
        for s in srcs.iter_mut() {
            if s.inflow {
                if frame < s.start || frame > s.end {
                    continue;
                }
            } else {
                if s.done || frame < s.start || !first {
                    continue;
                }
                s.done = true;
            }
            let (m0, m1) = if s.animated {
                match pose_pair(&s.poses, frame) {
                    Some((a, b)) => (*a, *b),
                    None => continue,
                }
            } else {
                (s.pose0, s.pose0)
            };
            let m = if m0 == m1 { m0 } else { m0 * (1.0 - alpha) + m1 * alpha };
            // una fuente que se encoge suelta solo la parte de la red que cabe en su nuevo
            // tamaño; aplastada (escala 0) no suelta nada
            let fit = (m.determinant() / s.pose0.determinant()).abs();
            if !(fit > 1e-6) {
                continue;
            }
            if s.inflow {
                // ocupación de la red de la fuente con las partículas que ya existen
                s.occ.iter_mut().for_each(|w| *w = 0);
                if !self.parts.is_empty() {
                    let to_lat = s.pose0 * m.inverse();
                    let to_world = m * s.pose0.inverse();
                    let (mut lo, mut hi) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
                    let ext = Vec3::new(s.lat.n[0] as f32, s.lat.n[1] as f32, s.lat.n[2] as f32) * s.lat.h;
                    for c in 0..8 {
                        let q = s.lat.lo + ext * Vec3::new((c & 1) as f32, ((c >> 1) & 1) as f32, ((c >> 2) & 1) as f32);
                        let w = to_world.transform_point3(q);
                        lo = lo.min(w);
                        hi = hi.max(w);
                    }
                    let lat = s.lat;
                    let cell_pt = &s.cell_pt;
                    // un punto queda ocupado si hay una partícula a menos de 0.9 separaciones
                    let r2 = (0.9 * lat.h) * (0.9 * lat.h);
                    let pad = Vec3::splat(lat.h);
                    let (lo, hi) = (lo - pad, hi + pad);
                    let hits: Vec<u32> = self.parts.par_iter().with_min_len(4096).flat_map_iter(|p| {
                        let mut out = [u32::MAX; 27];
                        if !(p.x.cmplt(lo).any() || p.x.cmpgt(hi).any()) {
                            let q = to_lat.transform_point3(p.x);
                            let g = ((q - lat.lo) / lat.h).floor();
                            let mut n = 0;
                            for c in 0..27i32 {
                                let (i, j, k) = (g.x as i32 + c / 9 - 1, g.y as i32 + (c / 3) % 3 - 1, g.z as i32 + c % 3 - 1);
                                if i < 0 || j < 0 || k < 0 || i >= lat.n[0] as i32 || j >= lat.n[1] as i32 || k >= lat.n[2] as i32 {
                                    continue;
                                }
                                let id = (i as usize * lat.n[1] + j as usize) * lat.n[2] + k as usize;
                                if cell_pt[id].distance_squared(q) < r2 {
                                    out[n] = id as u32;
                                    n += 1;
                                }
                            }
                        }
                        out.into_iter().take_while(|&c| c != u32::MAX)
                    }).collect();
                    for c in hits {
                        s.occ[(c >> 6) as usize] |= 1u64 << (c & 63);
                    }
                }
            }
            let dir_w = if s.dir != Vec3::ZERO {
                let d = if s.animated { m.transform_vector3(s.dir) } else { s.dir };
                d.normalize_or_zero()
            } else {
                Vec3::ZERO
            };
            let center = m.transform_point3(s.center);
            let inv0 = s.pose0.inverse();
            let mut mix = Vec4::ZERO;
            mix[s.mat as usize] = 1.0;
            for (&pl, &cell) in s.points.iter().zip(&s.cells) {
                if s.inflow && s.occ[(cell >> 6) as usize] >> (cell & 63) & 1 == 1 {
                    continue; // ya hay material ahí
                }
                // siempre las mismas celdas para el mismo tamaño
                if fit < 0.999 && (cell.wrapping_mul(0x9E37_79B1) >> 8) as f32 >= fit * 16_777_216.0 {
                    continue;
                }
                // las fuentes de flujo rellenan los mismos huecos cuadro tras cuadro: con la
                // misma posición saldrían columnas perfectas. Cada tanda se mueve al azar
                // dentro de su subcelda (el SPH necesita la red exacta)
                // (en el espacio de muestreo: en el local, la escala del objeto agrandaría el salto)
                let pl = if s.inflow && self.backend != 1 {
                    let c = cell as usize;
                    let (i, j, k) = (c / (s.lat.n[1] * s.lat.n[2]), c / s.lat.n[2] % s.lat.n[1], c % s.lat.n[2]);
                    let q = s.lat.lo + (Vec3::new(i as f32, j as f32, k as f32) + Vec3::new(rng.f(), rng.f(), rng.f())) * s.lat.h;
                    inv0.transform_point3(q)
                } else {
                    pl
                };
                let x = m.transform_point3(pl);
                if !self.inside_domain(x) {
                    continue;
                }
                let id = self.node_of(x);
                // nada dentro de un objeto ni más cerca de una cara de lo que reposa el
                // material: así lo emitido junto a una pared nace ya tocándola
                let near_d = self.sdf.dist[id].min(self.dyn_sdf.as_ref().map_or(f32::INFINITY, |d| d.dist[id]));
                if near_d.is_finite() {
                    let deep = self.sdf.phi[id].min(self.dyn_sdf.as_ref().map_or(f32::INFINITY, |d| d.phi[id])) < -0.9 * self.dx;
                    let (cs, n) = contacts_at(x, 2.0 * self.dx, 0.0, [u32::MAX; 3], true, true, false,
                                              &self.stat, &self.statics, &self.dynsurf, &self.movers, self.dx);
                    if deep || (n > 0 && cs[0].d < thr) {
                        continue;
                    }
                }
                // una lámina (pared sin grosor) entre el punto y el centro de la fuente:
                // ese trozo de la fuente queda del otro lado y no emite
                if self.sdf.dist[id].is_finite() && self.behind_sheet(x, center) {
                    continue;
                }
                let mut v = s.vel;
                if s.speed != 0.0 && dir_w != Vec3::ZERO {
                    v += cone(dir_w, s.spread, &mut rng) * s.speed;
                }
                if self.p.noise > 0.0 {
                    // dirección al azar, proporcional a la velocidad (y un poco aunque esté quieto)
                    let r = loop {
                        let q = Vec3::new(rng.f(), rng.f(), rng.f()) * 2.0 - Vec3::ONE;
                        if q.length_squared() <= 1.0 {
                            break q;
                        }
                    };
                    v += r * self.p.noise * (v.length() + 0.05);
                }
                if s.inherit != 0.0 && s.animated {
                    v += (m1.transform_point3(pl) - m0.transform_point3(pl)) / frame_dt * s.inherit;
                }
                new.push(Particle { x, v, c: Mat3::ZERO, be: Mat3::IDENTITY, j: 1.0, mix, mat: s.mat, pure: true,
                                    id: 0, cn: Vec3::ZERO, cd: f32::INFINITY, cv: Vec3::ZERO, cb: 0.0,
                                    c2n: Vec3::ZERO, c2d: f32::INFINITY, c3n: Vec3::ZERO, c3d: f32::INFINITY, ctri: [u32::MAX; 3] });
            }
        }
        self.sources = srcs;
        self.rng = rng;
        if !new.is_empty() {
            for p in new.iter_mut() {
                p.id = self.next_id;
                self.next_id = self.next_id.wrapping_add(1);
            }
            self.parts.extend(new);
            self.pmax = f32::INFINITY; // material nuevo: rigidez completa hasta medir
        }
    }

    /// ¿Hay una lámina fija entre `x` y `center`, muy cerca de `x`?
    fn behind_sheet(&self, x: Vec3, center: Vec3) -> bool {
        let Some(h) = self.stat.closest(x, 2.0 * self.dx) else { return false };
        if !self.statics[self.stat.cid[h.tri as usize] as usize].thin {
            return false;
        }
        let n = self.stat.face_normal(h.tri);
        let (sx, sc) = ((x - h.q).dot(n), (center - h.q).dot(n));
        sx * sc < 0.0 && sc.abs() > 0.5 * self.dx
    }

    /// Velocidad de salida más alta entre las fuentes activas en el cuadro.
    fn source_speed(&self, frame: i32) -> f32 {
        self.sources.iter().filter(|s| if s.inflow { frame >= s.start && frame <= s.end } else { !s.done && frame >= s.start })
            .map(|s| s.speed.abs() + s.vel.length()).fold(0.0, f32::max)
    }

    /// Prepara las rejillas opcionales según lo que pidan los fluidos.
    fn ensure_buffers(&mut self) {
        let n = self.grid.len();
        let need_aux = self.p.volume_time > 0.0 || self.mats.iter().any(|m| m.flip > 0.0) || self.foam.p.enabled;
        if need_aux && self.aux.is_empty() {
            self.aux = vec![Vec4::ZERO; n];
        }
        if self.p.diffusion > 0.0 && self.mats.len() > 1 && self.cgrid.is_empty() {
            self.cgrid = vec![Vec4::ZERO; n];
        }
        if self.fields.any() {
            self.fields.ensure(n);
        }
    }

    /// Avanza un cuadro completo. Devuelve el número de subpasos.
    pub fn step_frame(&mut self, frame: i32, frame_dt: f32) -> u32 {
        #[cfg(feature = "salva")]
        if self.backend == 1 {
            return self.step_frame_salva(frame, frame_dt);
        }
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
        let p = self.p;
        let h = 0.5 * self.dx;
        let mut t = 0.0;
        let mut steps = 0;
        let mut vmax = self.parts.par_iter().map(|p| p.v.length()).reduce(|| 0.0, f32::max);
        let rho_min = self.mats.iter().map(|m| m.density).fold(f32::INFINITY, f32::min);
        // la onda elástica más rápida entre los fluidos
        let el2 = self.mats.iter().map(|m| 4.0 / 3.0 * m.shear_modulus / m.density).fold(0.0, f32::max);
        // límite capilar del paso de tiempo
        let dt_cap = if p.surface_tension > 0.0 {
            0.5 * (rho_min * self.dx.powi(3) / (std::f32::consts::TAU * p.surface_tension)).sqrt()
        } else {
            f32::INFINITY
        };
        // la mezcla se hace por tandas: cuando la difusión acumulada ya se nota
        let mix_every = if self.cgrid.is_empty() { f32::INFINITY } else { 0.02 * self.dx * self.dx / p.diffusion.max(1e-12) };
        while t < frame_dt - 1e-7 {
            if CANCEL.load(Ordering::Relaxed) {
                break;
            }
            let vref = vmax.max(vcol);
            // velocidad del sonido: al menos 3x lo más rápido que se mueve (los impactos se
            // embarran en lugar de rebotar) y, en reposo, la justa para que el material
            // más comprimido no pase de ~4 % de compresión
            let mut floor = p.sound_speed;
            if p.adaptive_sound {
                let need = if self.pmax.is_finite() { (self.pmax / 0.04).sqrt() } else { f32::INFINITY };
                floor = need.clamp(0.3 * p.sound_speed, p.sound_speed);
                // baja poco a poco, sube de inmediato
                floor = floor.max(self.cur_cs.min(p.sound_speed) * 0.985);
            }
            let cs = floor.max(3.0 * vref);
            self.cur_cs = cs;
            let c = (el2 + cs * cs).sqrt();
            let mut dt = (p.cfl * self.dx / (vref + c)).min(dt_cap);
            dt = dt.min(frame_dt - t);
            // repartir el resto para no terminar con un subpaso diminuto
            let left = frame_dt - t;
            if left > dt && left < 2.0 * dt {
                dt = left * 0.5;
            }
            if steps > 0 {
                let alpha = t / frame_dt;
                let t0 = std::time::Instant::now();
                vcol = self.build_dynamic(alpha, frame_dt);
                self.prof[4] += t0.elapsed().as_secs_f64();
                // emitir cuando el material pudo haberse movido un cuarto de separación
                if self.emit_travel >= 0.25 * h {
                    let t0 = std::time::Instant::now();
                    self.emit(frame, alpha, frame_dt, false);
                    self.emit_travel = 0.0;
                    self.prof[5] += t0.elapsed().as_secs_f64();
                }
            }
            vmax = self.substep(dt);
            self.emit_travel += vmax.max(vsrc).max(0.02) * dt;
            self.mix_dt += dt;
            if self.mix_dt >= mix_every {
                let t0 = std::time::Instant::now();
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
            self.step_foam(frame, frame_dt);
            self.prof[7] += t0.elapsed().as_secs_f64();
        }
        self.last_substeps = steps;
        steps
    }

    /// Ordena las partículas por bloque (índices) y marca los bloques activos de la rejilla.
    fn sort_blocks(&mut self) {
        let inv = 1.0 / self.dx;
        let origin = self.origin;
        let nb = self.nb;
        let n = self.parts.len();
        self.keys.resize(n, 0);
        self.keys.par_iter_mut().zip(self.parts.par_iter()).with_min_len(4096).for_each(|(k, p)| {
            let g = ((p.x - origin) * inv - Vec3::splat(0.5)).floor().max(Vec3::ZERO);
            let bi = (g.x as usize / B).min(nb[0] - 1);
            let bj = (g.y as usize / B).min(nb[1] - 1);
            let bk = (g.z as usize / B).min(nb[2] - 1);
            *k = ((bi * nb[1] + bj) * nb[2] + bk) as u32;
        });
        // conteo
        let nblk = nb[0] * nb[1] * nb[2];
        self.boff.iter_mut().for_each(|c| *c = 0);
        for &k in &self.keys {
            self.boff[k as usize + 1] += 1;
        }
        for l in self.pblocks.iter_mut() {
            l.clear();
        }
        // quitar las marcas anteriores y limpiar esos nodos (no dejar masa vieja)
        self.clear_active();
        for b in 0..nblk {
            let cnt = self.boff[b + 1];
            if cnt > 0 {
                let bk = b % nb[2];
                let bj = (b / nb[2]) % nb[1];
                let bi = b / (nb[1] * nb[2]);
                self.pblocks[(bi & 1) << 2 | (bj & 1) << 1 | (bk & 1)].push(b as u32);
                // una partícula escribe en su bloque y en el siguiente por cada eje; su
                // reflejo en una pared (y la tensión superficial) alcanzan un nodo hacia atrás
                for c in 0..27usize {
                    let (di, dj, dk) = (c / 9, (c / 3) % 3, c % 3);
                    let (i, j, k) = ((bi + di).wrapping_sub(1), (bj + dj).wrapping_sub(1), (bk + dk).wrapping_sub(1));
                    if i < nb[0] && j < nb[1] && k < nb[2] {
                        let id = (i * nb[1] + j) * nb[2] + k;
                        if self.bflag[id] == 0 {
                            self.bflag[id] = 1;
                            self.active.push(id as u32);
                        }
                    }
                }
            }
            self.boff[b + 1] += self.boff[b];
        }
        self.order.resize(n, 0);
        // ordenar en contenedor aparte para no pisar los desplazamientos
        let mut cur: Vec<u32> = self.boff[..nblk].to_vec();
        for (i, &k) in self.keys.iter().enumerate() {
            let c = &mut cur[k as usize];
            self.order[*c as usize] = i as u32;
            *c += 1;
        }
        // cada cierto número de subpasos, reordenar físicamente (localidad de caché)
        self.since_sort += 1;
        if self.since_sort >= SORT_EVERY {
            self.since_sort = 0;
            let parts = &self.parts;
            self.scratch.clear();
            self.scratch.par_extend(self.order.par_iter().with_min_len(4096).map(|&i| parts[i as usize]));
            std::mem::swap(&mut self.parts, &mut self.scratch);
            self.order.par_iter_mut().enumerate().with_min_len(4096).for_each(|(i, o)| *o = i as u32);
        }
    }

    fn clear_active(&mut self) {
        if !self.vort.is_empty() {
            let vp = GridPtr(self.vort.as_mut_ptr());
            let (dims, nb) = (self.dims, self.nb);
            self.active.par_iter().with_min_len(64).for_each(|&b| {
                let vp = &vp;
                // SAFETY: los bloques no se solapan
                for_block_rows(b as usize, nb, dims, |row| unsafe {
                    std::ptr::write_bytes(vp.0.add(row), 0, B);
                });
            });
        }
        let gp = GridPtr(self.grid.as_mut_ptr());
        let np = GridPtr(if self.nrm.is_empty() { std::ptr::null_mut() } else { self.nrm.as_mut_ptr() });
        let ap = GridPtr(if self.aux.is_empty() { std::ptr::null_mut() } else { self.aux.as_mut_ptr() });
        let (dims, nb) = (self.dims, self.nb);
        self.active.par_iter().with_min_len(64).for_each(|&b| {
            let (gp, np, ap) = (&gp, &np, &ap);
            for_block_rows(b as usize, nb, dims, |row| unsafe {
                // SAFETY: los bloques no se solapan
                std::slice::from_raw_parts_mut(gp.0.add(row), B).fill(Vec4::ZERO);
                if !np.0.is_null() {
                    std::slice::from_raw_parts_mut(np.0.add(row), B).fill(Vec4::ZERO);
                }
                if !ap.0.is_null() {
                    std::slice::from_raw_parts_mut(ap.0.add(row), B).fill(Vec4::ZERO);
                }
            });
        });
        for &b in &self.active {
            self.bflag[b as usize] = 0;
        }
        self.active.clear();
    }

    /// Tabla de materiales lista para un subpaso de duración `dt`.
    fn pm_table(&self, dt: f32) -> [PM; NMAT] {
        let mut t = [PM::default(); NMAT];
        for (i, m) in self.mats.iter().enumerate() {
            t[i] = PM {
                rho: m.density,
                mu: m.shear_modulus,
                ys: m.yield_stress,
                k: m.consistency.max(1e-6),
                n: m.flow_index,
                relaxf: if m.relax_time > 0.0 { (-dt / m.relax_time).exp() } else { 1.0 },
                coh: m.cohesion,
                ten_rate: 2.0 * 10f32.powf(m.flow_index.min(1.0)),
                flip: m.flip.clamp(0.0, 0.99),
                lnk: m.consistency.max(1e-6).ln(),
            };
        }
        for i in self.mats.len()..NMAT {
            t[i] = t[0];
        }
        t
    }

    fn substep(&mut self, dt: f32) -> f32 {
        let dx = self.dx;
        let inv_dx = 1.0 / dx;
        let dims = self.dims;
        let lim = self.lim;
        let nb = self.nb;
        let origin = self.origin;
        let p = self.p;
        let pvol = self.pvol;
        let rdx = self.rdx();
        let skin = self.skin();
        let pmt = self.pm_table(dt);
        let has_aux = !self.aux.is_empty();
        // hasta dónde se trata la pared como espejo (el alcance del núcleo: más lejos
        // ningún nodo de la partícula queda detrás de la cara)
        let r_mirror = 1.5 * dx;

        // 1) ordenar por bloques y limpiar la rejilla activa
        let t0 = std::time::Instant::now();
        self.sort_blocks();
        self.prof[0] += t0.elapsed().as_secs_f64();

        // 2) P2G por bloques en 8 colores (sin escrituras en conflicto)
        let t0 = std::time::Instant::now();
        let gp = GridPtr(self.grid.as_mut_ptr());
        let ap = GridPtr(if has_aux { self.aux.as_mut_ptr() } else { std::ptr::null_mut() });
        let parts = &self.parts;
        let order = &self.order;
        let off = &self.boff;
        let cs = self.cur_cs;
        let cs2 = cs * cs;
        let bulk_c = 0.12 * p.bulk_damping * cs * dx;
        let gamma = p.surface_tension;
        let d_inv = 4.0 * inv_dx * inv_dx;
        // con tensión superficial el líquido aguanta la succión capilar sin deshacerse
        let ten_cap = 4.0 * gamma * inv_dx;
        for color in 0..8 {
            self.pblocks[color].par_iter().with_min_len(8).for_each(|&b| {
                let (gp, ap) = (&gp, &ap);
                for &pi in &order[off[b as usize] as usize..off[b as usize + 1] as usize] {
                    let pt = &parts[pi as usize];
                    let m = pm_of(&pmt, pt);
                    let pmass = m.rho * pvol;
                    let kappa = m.rho * cs2;
                    let gx = (pt.x - origin) * inv_dx;
                    let base = (gx - Vec3::splat(0.5)).floor();
                    let fx = gx - base;
                    let w = weights(fx);
                    // tensión de Kirchhoff: presión + desviador elástico
                    let jj = pt.j.min(max_j(&m, ten_cap, kappa));
                    let tr = pt.be.x_axis.x + pt.be.y_axis.y + pt.be.z_axis.z;
                    let dev = pt.be - Mat3::from_diagonal(Vec3::splat(tr / 3.0));
                    // viscosidad volumétrica artificial: absorbe la energía de compresión (no rebota)
                    let divv = pt.c.x_axis.x + pt.c.y_axis.y + pt.c.z_axis.z;
                    let bulk = bulk_c * m.rho * divv * jj;
                    let tau = Mat3::from_diagonal(Vec3::splat(0.5 * kappa * (jj * jj - 1.0) + bulk)) + dev * m.mu;
                    let bs = [base.x as usize, base.y as usize, base.z as usize];
                    let pv = pt.v * pmass;
                    // SAFETY (todo el bloque): bloques del mismo color están a >= 8 nodos; una
                    // partícula escribe entre 1 nodo antes y 6 después del inicio de su bloque
                    if !(pt.cd < r_mirror) {
                        // lejos de toda pared: el camino de siempre
                        let af = (tau * (-dt * pvol * d_inv) + pt.c * pmass) * dx;
                        unsafe { splat(gp.0, ap.0, dims, bs, fx, &w, pv.extend(pmass), &af) };
                        continue;
                    }
                    // junto a una pared: nada pasa a los nodos del otro lado, y el reflejo
                    // de la partícula aporta lo que vendría de ahí (la reacción de la pared).
                    // Según lo pegajosa que sea la pared, el reflejo lleva la velocidad a lo
                    // largo de la cara igual (resbala) o contraria (no desliza).
                    let pl = planes_of(pt, inv_dx);
                    let n = pl.n[0];
                    let beta = pt.cb;
                    let wall_p = pt.cv * pmass;
                    let r = reflect_mat(n);
                    let rv = reflect_vel(n, beta);
                    let kf = -dt * pvol * inv_dx;
                    let cmat = pt.c * (pmass * dx);
                    let ax = axis_fit(gx, bs, fx, &w, &pl);
                    let fit = if ax.is_none() { wall_fit(gx, &pl, dims) } else { WallFit { iz: 1.0, mbar: Vec3::ZERO, vinv: Mat3::ZERO } };
                    let (vinv, mbar) = match &ax {
                        Some(a) => (Mat3::from_diagonal(a.vinv), a.mbar),
                        None => (fit.vinv, fit.mbar),
                    };
                    // fuerza interna con el gradiente del ajuste lineal de estos nodos
                    let fmat = tau * vinv * kf;
                    let af = fmat + cmat;
                    let c0 = pv - af * mbar;
                    // lo que recibe un nodo real desde su reflejo (d = posición del reflejo)
                    let am = rv * cmat + r * fmat * (1.0 - beta) + tau * r * vinv * (beta * kf);
                    let cm = wall_p + rv * (pv - wall_p) - am * mbar;
                    // en posiciones respecto a la imagen de la partícula: d = R·dm
                    let afm = am * r;
                    if let Some(ax) = &ax {
                        // cara alineada con un eje (lo normal en suelos y paredes): todo se
                        // resuelve a lo largo de ese eje y el resto va por el camino rápido
                        unsafe {
                            splat(gp.0, ap.0, dims, bs, fx, &ax.wr, c0.extend(pmass), &af);
                            if ax.zm > 0.0 {
                                splat(gp.0, ap.0, dims, ax.bm, ax.fm, &ax.wm, cm.extend(pmass), &afm);
                            }
                        }
                        continue;
                    }
                    // cara inclinada o rincón: nodo a nodo
                    let iz = fit.iz;
                    wall_nodes(gx, &pl, dims, |id, wt, d| {
                        let mom = (c0 + af * d).extend(pmass) * (wt * iz);
                        unsafe {
                            *gp.0.add(id) += mom;
                            if has_aux {
                                *ap.0.add(id) += Vec4::new(0.0, 0.0, 0.0, wt * iz);
                            }
                        }
                    }, |id, wt, dm| {
                        let mom = (cm + afm * dm).extend(pmass) * (wt * iz);
                        unsafe {
                            *gp.0.add(id) += mom;
                            if has_aux {
                                *ap.0.add(id) += Vec4::new(0.0, 0.0, 0.0, wt * iz);
                            }
                        }
                    });
                }
            });
        }
        self.prof[1] += t0.elapsed().as_secs_f64();

        // 3) actualizar rejilla: gravedad + tensión superficial + campos + bordes
        let t0 = std::time::Instant::now();
        let sdf = &self.sdf;
        let dsdf = self.dyn_sdf.as_ref();
        let gdt = p.gravity * dt;
        let rho_min = self.mats.iter().map(|m| m.density).fold(f32::INFINITY, f32::min);
        // tensión superficial (CSF en la rejilla): normales de la superficie libre
        let st_on = gamma > 0.0;
        let inv_cell_mass = 1.0 / (rho_min * dx * dx * dx);
        let (sy, sx) = (dims[2], dims[1] * dims[2]);
        if st_on {
            let grid = &self.grid;
            let aux = &self.aux;
            let np = GridPtr(self.nrm.as_mut_ptr());
            // cuánto líquido hay en el nodo: por número de partículas si se lleva la cuenta
            let fill = |id: usize| if has_aux { (aux[id].w * (1.0 / REST_OCC)).min(1.0) } else { (grid[id].w * inv_cell_mass).min(1.0) };
            self.active.par_iter().with_min_len(16).for_each(|&b| {
                let np = &np;
                for_block_rows(b as usize, nb, dims, |row| {
                    for kk in 0..B {
                        let id = row + kk;
                        let mut out = Vec4::ZERO;
                        if id >= sx + sy + 1 && id + sx + sy + 1 < grid.len() {
                            let g = Vec3::new(fill(id + sx) - fill(id - sx), fill(id + sy) - fill(id - sy), fill(id + 1) - fill(id - 1)) * (0.5 * inv_dx);
                            let l = g.length();
                            if l * dx > 0.03 {
                                out = (g / l).extend(l);
                            }
                        }
                        // SAFETY: los bloques no se solapan
                        unsafe { *np.0.add(id) = out };
                    }
                });
            });
        }
        let nrm = &self.nrm;
        let st_acc = gamma * dt;
        let cell_vol = dx * dx * dx;
        // cambio de velocidad por tensión superficial en un nodo:
        // divergencia del tensor capilar T = |∇c|·I − ∇c∇cᵀ/|∇c|
        let st_dv = |id: usize, mass: f32, phi: f32| -> Vec3 {
            let t_col = |j: usize, ax: usize| -> Vec3 {
                let q = nrm[j];
                if q.w <= 0.0 {
                    return Vec3::ZERO;
                }
                let n = q.truncate();
                let mut e = Vec3::ZERO;
                e[ax] = 1.0;
                (e - n * n[ax]) * q.w
            };
            let div = (t_col(id + sx, 0) - t_col(id - sx, 0) + t_col(id + sy, 1) - t_col(id - sy, 1)
                + t_col(id + 1, 2) - t_col(id - 1, 2)) * (0.5 * inv_dx);
            // junto a un colisionador no hay superficie libre
            let wet = (phi / (1.5 * dx)).clamp(0.0, 1.0);
            div * (st_acc * wet / (mass / cell_vol).max(0.25 * rho_min))
        };
        // el recorte en nodos casi vacíos deja un empuje neto pequeño: se resta para
        // que una gota no se propulse sola
        let st_fix = if st_on {
            let grid = &self.grid;
            let dsdf_r = self.dyn_sdf.as_ref();
            let sdf_r = &self.sdf;
            let (mom, mass) = self.active.par_iter().with_min_len(16).map(|&b| {
                let (mut mom, mut mass) = (Vec3::ZERO, 0.0f32);
                for_block_rows(b as usize, nb, dims, |row| {
                    for id in row..row + B {
                        let m = grid[id].w;
                        if m > 0.0 {
                            let phi = sdf_r.phi[id].min(dsdf_r.map_or(f32::INFINITY, |d| d.phi[id]));
                            mom += st_dv(id, m, phi) * m;
                            mass += m;
                        }
                    }
                });
                (mom, mass)
            }).reduce(|| (Vec3::ZERO, 0.0), |a, b| (a.0 + b.0, a.1 + b.1));
            if mass > 0.0 { mom / mass } else { Vec3::ZERO }
        } else {
            Vec3::ZERO
        };
        let gp = GridPtr(self.grid.as_mut_ptr());
        let ap = GridPtr(if has_aux { self.aux.as_mut_ptr() } else { std::ptr::null_mut() });
        let fields = &self.fields;
        let f_on = fields.active();
        self.active.par_iter().with_min_len(16).for_each(|&b| {
            let (gp, ap) = (&gp, &ap);
            for_block_rows(b as usize, nb, dims, |row| {
                let j = (row / dims[2]) % dims[1];
                let i = row / (dims[1] * dims[2]);
                let k0 = row % dims[2];
                for kk in 0..B {
                    let id = row + kk;
                    // SAFETY: los bloques no se solapan
                    let g = unsafe { &mut *gp.0.add(id) };
                    if g.w <= 0.0 {
                        continue;
                    }
                    let v0 = g.truncate() / g.w;
                    let mut v = v0 + gdt;
                    let sphi = sdf.phi[id];
                    let dphi = dsdf.map_or(f32::INFINITY, |d| d.phi[id]);
                    if st_on {
                        v += st_dv(id, g.w, sphi.min(dphi)) - st_fix;
                    }
                    if f_on {
                        v = fields.apply(id, v, dt);
                    }
                    // red de seguridad: un nodo dentro de un sólido no deja entrar más
                    // (las caras de verdad se resuelven por partícula)
                    if sphi.min(dphi) < 0.0 {
                        let (n, vc) = match dsdf {
                            Some(d) if dphi < sphi => (d.normal[id], d.vel[id]),
                            _ => (sdf.normal[id], Vec3::ZERO),
                        };
                        let vn = (v - vc).dot(n);
                        if vn < 0.0 {
                            v -= n * vn;
                        }
                    }
                    // bordes del dominio: deslizamiento
                    let k = k0 + kk;
                    if i < MARGIN && v.x < 0.0 || i + MARGIN >= lim[0] && v.x > 0.0 {
                        v.x = 0.0;
                    }
                    if j < MARGIN && v.y < 0.0 || j + MARGIN >= lim[1] && v.y > 0.0 {
                        v.y = 0.0;
                    }
                    if k < MARGIN && v.z < 0.0 || k + MARGIN >= lim[2] && v.z > 0.0 {
                        v.z = 0.0;
                    }
                    *g = v.extend(g.w);
                    if has_aux {
                        // SAFETY: mismo nodo, mismo bloque
                        let a = unsafe { &mut *ap.0.add(id) };
                        *a = (v - v0).extend(a.w);
                    }
                }
            });
        });
        if p.vorticity > 0.0 && self.vort.len() == self.grid.len() {
            confine_vorticity(&mut self.grid, &mut self.aux, &mut self.vort, &self.active, sdf, dsdf,
                              dims, self.nb, dx, dt, p.vorticity, has_aux);
        }
        self.prof[2] += t0.elapsed().as_secs_f64();

        // 4) G2P + contacto exacto con las mallas + plasticidad Herschel-Bulkley
        let t0 = std::time::Instant::now();
        let grid = &self.grid;
        let aux = &self.aux;
        let lo = Vec3::splat(MARGIN as f32 * dx) + origin;
        let hi = origin + Vec3::new((lim[0] - 1 - MARGIN) as f32, (lim[1] - 1 - MARGIN) as f32, (lim[2] - 1 - MARGIN) as f32) * dx;
        let reach = 1.5 * rdx;
        // compresión máxima que se recuerda: más allá se acepta como pérdida de volumen,
        // si no, el impacto se guarda como resorte y despega lo embarrado
        // (con conservación de volumen no se olvida nada: la presión tiene que poder
        // deshacer cualquier apelmazamiento)
        let min_j: f32 = if p.volume_time > 0.0 { 0.4 } else { 0.9 };
        // capa de partículas en contacto con la pared (una separación) y su inercia por área
        let wall_layer = skin + 0.35 * dx;
        let inv_gap = 1.0 / (0.5 * rdx);
        // factores de pared por colisionador y fluido; al final, los de "abertura estrecha"
        let ncol = self.statics.len() + self.movers.len();
        let mut colf = vec![ColF::default(); (ncol + 1) * NMAT];
        for (ci, pr) in self.statics.iter().map(|s| &s.props).chain(self.movers.iter().map(|m| &m.props)).enumerate() {
            for (mi, m) in self.mats.iter().enumerate() {
                colf[ci * NMAT + mi] = self.resolve(pr, m, dt);
            }
        }
        for (mi, m) in self.mats.iter().enumerate() {
            colf[ncol * NMAT + mi] = self.resolve(&ColProps { narrow: true, ..Default::default() }, m, dt);
        }
        let colf = &colf;
        let (stat, statics, dynsurf, movers) = (&self.stat, &self.statics, &self.dynsurf, &self.movers);
        let rq = r_mirror.max(reach + skin) + 0.05 * dx + self.mmax;
        // las otras caras de un rincón solo importan si están al alcance del núcleo
        let r_more = 1.55 * dx + self.mmax;
        let any_col = !stat.is_empty() || !dynsurf.is_empty();
        let vol_rate = if p.volume_time > 0.0 && has_aux { 1.0 - (-dt / p.volume_time).exp() } else { 0.0 };
        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;
        let (vmax, pmax) = self.parts
            .par_iter_mut()
            .with_min_len(1024)
            .map(|pt| {
                let m = pm_of(&pmt, pt);
                let kappa = m.rho * cs2;
                let gx = (pt.x - origin) * inv_dx;
                let base = (gx - Vec3::splat(0.5)).floor();
                let fx = gx - base;
                let w = weights(fx);
                let (bi, bj, bk) = (base.x as usize, base.y as usize, base.z as usize);
                let bs = [bi, bj, bk];
                let (mut nv, nc, av);
                if !(pt.cd < r_mirror) {
                    let (sv, cm, sa) = gather(grid, aux, dims, bs, fx, &w);
                    nv = sv;
                    nc = cm * (4.0 * inv_dx);
                    av = sa;
                } else {
                    // junto a una pared: solo los nodos de este lado, más sus reflejos
                    let pl = planes_of(pt, inv_dx);
                    let cvel = pt.cv;
                    let r = reflect_mat(pl.n[0]);
                    let rv = reflect_vel(pl.n[0], pt.cb);
                    let (mut sv, mut bm, mut sa);
                    // lo recogido por el reflejo: Σ w·v, Σ w·v⊗dm, Σ w, Σ w·dm
                    let (sv2, bm2, sa2, z2, m12);
                    let (vinv, mbar);
                    if let Some(ax) = axis_fit(gx, bs, fx, &w, &pl) {
                        (sv, bm, sa) = gather(grid, aux, dims, bs, fx, &ax.wr);
                        (sv2, bm2, sa2) = if ax.zm > 0.0 { gather(grid, aux, dims, ax.bm, ax.fm, &ax.wm) } else { (Vec3::ZERO, Mat3::ZERO, Vec4::ZERO) };
                        z2 = ax.zm;
                        let mut m = Vec3::ZERO;
                        m[ax.k] = ax.m1m;
                        m12 = m;
                        vinv = Mat3::from_diagonal(ax.vinv);
                        mbar = ax.mbar;
                    } else {
                        let fit = wall_fit(gx, &pl, dims);
                        let iz = fit.iz;
                        let (mut a_sv, mut a_sa, mut a_bm) = (Vec3::ZERO, Vec4::ZERO, Mat3::ZERO);
                        let (mut b_sv, mut b_sa, mut b_bm, mut b_z, mut b_m1) = (Vec3::ZERO, Vec4::ZERO, Mat3::ZERO, 0.0f32, Vec3::ZERO);
                        wall_nodes(gx, &pl, dims, |id, wt, d| {
                            let v = grid[id].truncate() * wt;
                            a_sv += v;
                            a_bm += Mat3::from_cols(v * d.x, v * d.y, v * d.z);
                            if has_aux {
                                a_sa += aux[id] * wt;
                            }
                        }, |id, wt, dm| {
                            let v = grid[id].truncate() * wt;
                            b_sv += v;
                            b_bm += Mat3::from_cols(v * dm.x, v * dm.y, v * dm.z);
                            b_z += wt;
                            b_m1 += dm * wt;
                            if has_aux {
                                b_sa += aux[id] * wt;
                            }
                        });
                        (sv, bm, sa) = (a_sv * iz, a_bm * iz, a_sa * iz);
                        (sv2, bm2, sa2, z2, m12) = (b_sv * iz, b_bm * iz, b_sa * iz, b_z * iz, b_m1 * iz);
                        vinv = fit.vinv;
                        mbar = fit.mbar;
                    }
                    // lo del reflejo, visto en el espejo: v' = c + Rv·(v − c), d' = R·dm
                    let cm1 = Mat3::from_cols(cvel * m12.x, cvel * m12.y, cvel * m12.z);
                    sv += cvel * z2 + rv * (sv2 - cvel * z2);
                    bm += (cm1 + rv * (bm2 - cm1)) * r;
                    sa += (rv * sa2.truncate()).extend(sa2.w);
                    // ajuste lineal con los nodos que hay, centrado en ellos
                    let cov = bm - Mat3::from_cols(sv * mbar.x, sv * mbar.y, sv * mbar.z);
                    nv = sv;
                    nc = cov * vinv * inv_dx;
                    av = sa;
                }
                // la partícula se mueve con la velocidad de la rejilla (suave)...
                let v_move = nv;
                let mut xn = pt.x + nv * dt;
                // ...y su velocidad conserva parte de la propia (FLIP): menos disipación
                // cuánto material hay alrededor (1 = lleno). Donde hay poco (gotas sueltas,
                // salpicaduras) no tiene sentido ni la presión ni guardar velocidad propia:
                // así las gotas que chocan se juntan en vez de rebotar como un gas
                let dense = if has_aux { ((av.w * (1.0 / REST_OCC) - 0.3) * 2.5).clamp(0.0, 1.0) } else { 1.0 };
                if m.flip > 0.0 && has_aux {
                    nv += (pt.v + av.truncate() - nv) * (m.flip * dense);
                }
                // contacto exacto con la malla en la posición nueva
                let (mut cn, mut cd, mut cvel) = (Vec3::ZERO, f32::INFINITY, Vec3::ZERO);
                let mut cb = 0.0;
                let (mut c2, mut c3) = ((Vec3::ZERO, f32::INFINITY), (Vec3::ZERO, f32::INFINITY));
                let mut ctri = [u32::MAX; 3];
                if any_col {
                    let xq = xn;
                    let nid = node_of(xn, origin, inv_dx, dims);
                    let nd = sdf.dist[nid].min(dsdf.map_or(f32::INFINITY, |d| d.dist[nid]));
                    if nd < rq + 0.87 * dx && near_enough(xn, rq + 0.3 * dx, sdf, dsdf, origin, inv_dx, dims) {
                        // muy dentro de un sólido se busca más lejos para poder sacarla
                        let inside = sdf.phi[nid].min(dsdf.map_or(f32::INFINITY, |d| d.phi[nid])) < -0.9 * dx;
                        // nada puede estar más lejos que lo que marca el nodo más cercano
                        let r = if inside { 3.0 * dx } else { rq.min(nd + 0.9 * dx) };
                        // cada superficie (fija, animada) solo se consulta si está cerca de este nodo
                        let (sd, dd) = (sdf.dist[nid], dsdf.map_or(f32::INFINITY, |d| d.dist[nid]));
                        let lim_n = r + 0.87 * dx;
                        // solo en rincones (caras de varias orientaciones) se buscan más caras
                        let corner = sdf.dist2[nid].min(dsdf.map_or(f32::INFINITY, |d| d.dist2[nid])) < r_more + 0.87 * dx
                            || (sd < r_more + 0.87 * dx && dd < r_more + 0.87 * dx);
                        // tres de cada cuatro subpasos basta con comprobar los triángulos de la vez anterior
                        let quick = !inside && (pt.id.wrapping_add(tick)) & 3 != 0;
                        let (cs, nc_found) = contacts_at(xn, r, if corner { r_more } else { 0.0 }, pt.ctri, sd < lim_n, dd < lim_n, quick,
                                                         stat, statics, dynsurf, movers, dx);
                        let mut cs = cs;
                        for q in 0..nc_found {
                            ctri[q] = cs[q].tri;
                            // una lámina no tiene dentro: si la partícula aparece del otro lado de
                            // una cara junto a la que estaba hace un subpaso, es que la atravesó
                            // (un impacto muy fuerte). Se la devuelve a su lado.
                            if cs[q].thin {
                                let n = cs[q].n;
                                // ...o si donde estaba al empezar el subpaso queda del otro lado
                                let before = (pt.x - xn).dot(n) + cs[q].d;
                                // (o si hace un subpaso estaba al otro lado de este mismo triángulo)
                                let t = cs[q].tri;
                                let crossed = before < 0.0
                                    || (pt.ctri[0] == t && pt.cd < dx && pt.cn.dot(n) < -0.5)
                                    || (pt.ctri[1] == t && pt.c2d < dx && pt.c2n.dot(n) < -0.5)
                                    || (pt.ctri[2] == t && pt.c3d < dx && pt.c3n.dot(n) < -0.5);
                                if crossed {
                                    cs[q].n = -n;
                                    cs[q].d = -cs[q].d;
                                }
                            }
                        }
                        if nc_found > 0 {
                            let c = cs[0];
                            let narrow = sdf.narrow[nid] || dsdf.is_some_and(|d| d.narrow[nid]);
                            let mut cf = colf[c.ci as usize * NMAT + pt.mat as usize];
                            if narrow {
                                // dentro de una abertura estrecha todas las superficies dejan deslizar
                                let nf = colf[ncol * NMAT + pt.mat as usize];
                                cf = ColF { slip: cf.slip.min(nf.slip), fr: cf.fr.min(nf.fr), wall: cf.wall.min(nf.wall), adh: cf.adh.max(nf.adh), adh_acc: cf.adh_acc.min(nf.adh_acc), hold: cf.hold.min(nf.hold) };
                            }
                            let (n, vc) = (c.n, c.vc);
                            let mut stick = Vec3::ZERO;
                            let ds = c.d - skin; // cuánto le falta para tocar
                            if ds < reach {
                                let wgt = 1.0 - (ds.max(0.0) / reach);
                                let vn = (nv - vc).dot(n);
                                // adherencia: lo que toca una superficie no se despega fácil
                                if vn > 0.0 {
                                    nv -= n * (vn * (1.0 - cf.adh) * wgt);
                                }
                                if ds > 0.1 * rdx {
                                    nv -= n * (cf.adh_acc * wgt * dt);
                                }
                            }
                            if c.d < wall_layer {
                                // tracción de pared según la reología: la primera capa de partículas
                                // se frena con τw = τy + K·(v/δ)ⁿ. Así el agua resbala, la miel no,
                                // y lo que la pared sostiene no depende de la resolución.
                                // Más la fricción de Coulomb: proporcional a lo que aprieta.
                                let vrel = nv - vc;
                                let vt = vrel - n * vrel.dot(n);
                                let l = vt.length();
                                if l > 1e-7 {
                                    let press = (0.5 * kappa * (1.0 - pt.j * pt.j)).max(0.0);
                                    let mut tau_w = cf.fr * press;
                                    if cf.wall > 0.0 {
                                        tau_w += cf.wall * (m.ys + m.k * (l * inv_gap).powf(m.n));
                                    }
                                    let dv = tau_w * dt / (m.rho * 0.5 * dx);
                                    stick = vt * (dv / l).min(1.0);
                                    nv -= stick;
                                }
                            }
                            // lo que la pared frenó a lo largo de la cara cuenta también para el
                            // avance de este subpaso: la capa agarrada se queda agarrada, no resbala
                            // con la rejilla. (Acercarse o alejarse de la cara sí va con la rejilla,
                            // para que la compresión que eso causa se note en la presión.)
                            xn = pt.x + (v_move - stick) * dt;
                            // la capa que toca una superficie pegajosa se queda en ella aunque el
                            // resto tire: el material se estira o se rompe más allá, dejando película
                            if cf.hold > 0.0 && ds < 0.6 * dx {
                                let away = (xn - pt.x - vc * dt).dot(n);
                                if away > 0.0 {
                                    // agarre completo en la primera capa; se apaga antes de la segunda
                                    xn -= n * (away * cf.hold * ((0.6 * dx - ds) / (0.35 * dx)).min(1.0));
                                }
                            }
                            // ninguna cara se atraviesa: la más cercana y, en los rincones, las demás
                            let mut ds3 = [f32::INFINITY; 3];
                            // primero los objetos animados y al final los fijos: si un objeto
                            // aprieta el material contra una pared, la pared es la que manda
                            const DYN_BIT: u32 = 1 << 31;
                            let mut ord = [0usize, 1, 2];
                            ord[..nc_found].sort_by_key(|&q| cs[q].tri & DYN_BIT == 0);
                            for &q in &ord[..nc_found] {
                                let (n, vc) = (cs[q].n, cs[q].vc);
                                // la distancia cambia si otra cara ya movió la partícula
                                let mut d = cs[q].d + (xn - xq).dot(n);
                                if d < skin {
                                    // tocó la cara: se queda sobre ella y pierde la velocidad hacia dentro
                                    let vn = (nv - vc).dot(n);
                                    if vn < 0.0 {
                                        nv -= n * vn;
                                    }
                                    xn += n * (skin - d);
                                    d = skin;
                                }
                                ds3[q] = d;
                            }
                            cn = n;
                            cd = ds3[0];
                            cvel = vc;
                            cb = cf.slip;
                            if nc_found > 1 {
                                c2 = (cs[1].n, ds3[1]);
                            }
                            if nc_found > 2 {
                                c3 = (cs[2].n, ds3[2]);
                            }
                        }
                    }
                }
                // una partícula con valores rotos no debe contagiar a la rejilla: se queda donde
                // estaba, en reposo
                if !(xn.is_finite() && nv.is_finite() && nc.is_finite()) {
                    pt.x = if pt.x.is_finite() { pt.x.clamp(lo, hi) } else { (lo + hi) * 0.5 };
                    (pt.v, pt.c, pt.be, pt.j) = (Vec3::ZERO, Mat3::ZERO, Mat3::IDENTITY, 1.0);
                    (pt.cn, pt.cd, pt.c2d, pt.c3d) = (Vec3::ZERO, f32::INFINITY, f32::INFINITY, f32::INFINITY);
                    return (0.0, 0.0);
                }
                pt.v = nv;
                pt.c = nc;
                pt.x = xn.clamp(lo, hi);
                pt.cn = cn;
                pt.cd = cd;
                pt.cv = cvel;
                pt.cb = cb;
                (pt.c2n, pt.c2d) = c2;
                (pt.c3n, pt.c3d) = c3;
                pt.ctri = ctri;

                // deformación (en SIMD)
                let f = Mat3A::IDENTITY + Mat3A::from(nc) * dt;
                let detf = f.determinant();
                let mut pr = 0.0;
                if detf > 1e-3 {
                    let mut j = pt.j * detf;
                    if vol_rate > 0.0 {
                        // conservar volumen: la compresión que recuerda la partícula se acerca a la
                        // que de verdad hay (partículas por nodo). Donde falta material, a cero.
                        let jt = (REST_OCC / av.w.max(1e-3)).min(1.0);
                        j += (jt - j) * vol_rate;
                        // material suelto: la compresión recordada se olvida en milésimas
                        if j < 1.0 && dense < 1.0 {
                            j = 1.0 - (1.0 - j) * (-(1.0 - dense) * dt * 200.0).exp();
                        }
                    }
                    pt.j = j.clamp(min_j, max_j(&m, ten_cap, kappa));
                    pr = 0.5 * cs2 * (1.0 - pt.j * pt.j);
                    let fbar = f * detf.cbrt().recip();
                    let be = fbar * Mat3A::from(pt.be) * fbar.transpose();
                    pt.be = plastic(be, m.mu, m.ys, m.k, m.n, dt, m.relaxf).into();
                } else {
                    pt.be = Mat3::IDENTITY;
                }
                (v_move.length_squared().max(0.25 * nv.length_squared()), pr)
            })
            .reduce(|| (0.0, 0.0), |a, b| (a.0.max(b.0), a.1.max(b.1)));
        self.pmax = pmax;
        self.prof[3] += t0.elapsed().as_secs_f64();
        vmax.sqrt()
    }

    /// Mezcla entre fluidos: las fracciones de cada partícula se acercan al promedio
    /// de su vecindad (difusión). No atraviesa paredes.
    fn mix_pass(&mut self, dt: f32) {
        if self.cgrid.is_empty() || self.parts.is_empty() {
            return;
        }
        let (dx, origin, dims, nb) = (self.dx, self.origin, self.dims, self.nb);
        let inv_dx = 1.0 / dx;
        // una pasada de promedio reparte sobre ~media celda; la tasa da la difusión pedida
        let rate = (self.p.diffusion * dt * 2.0 * inv_dx * inv_dx).min(0.5);
        let r_mirror = 1.5 * dx;
        // limpiar y volcar las fracciones
        let cp = GridPtr(self.cgrid.as_mut_ptr());
        self.active.par_iter().with_min_len(64).for_each(|&b| {
            let cp = &cp;
            for_block_rows(b as usize, nb, dims, |row| unsafe {
                // SAFETY: los bloques no se solapan
                std::slice::from_raw_parts_mut(cp.0.add(row), B).fill(Vec4::ZERO);
            });
        });
        let (parts, order, off) = (&self.parts, &self.order, &self.boff);
        for color in 0..8 {
            self.pblocks[color].par_iter().with_min_len(8).for_each(|&b| {
                let cp = &cp;
                for &pi in &order[off[b as usize] as usize..off[b as usize + 1] as usize] {
                    let pt = &parts[pi as usize];
                    let gx = (pt.x - origin) * inv_dx;
                    let base = (gx - Vec3::splat(0.5)).floor();
                    let fx = gx - base;
                    let w = weights(fx);
                    let (bi, bj, bk) = (base.x as usize, base.y as usize, base.z as usize);
                    let wall = pt.cd < r_mirror;
                    let pl = planes_of(pt, inv_dx);
                    for a in 0..3 {
                        for b in 0..3 {
                            let row = ((bi + a) * dims[1] + (bj + b)) * dims[2] + bk;
                            for cc in 0..3 {
                                if wall && behind(&pl, Vec3::new(a as f32 - fx.x, b as f32 - fx.y, cc as f32 - fx.z)) { continue }
                                // SAFETY: mismo esquema de colores que el P2G
                                unsafe { *cp.0.add(row + cc) += pt.mix * (w[a].x * w[b].y * w[cc].z) };
                            }
                        }
                    }
                }
            });
        }
        let cg = &self.cgrid;
        self.parts.par_iter_mut().with_min_len(2048).for_each(|pt| {
            let gx = (pt.x - origin) * inv_dx;
            let base = (gx - Vec3::splat(0.5)).floor();
            let fx = gx - base;
            let w = weights(fx);
            let (bi, bj, bk) = (base.x as usize, base.y as usize, base.z as usize);
            let wall = pt.cd < r_mirror;
            let pl = planes_of(pt, inv_dx);
            let mut s = Vec4::ZERO;
            for a in 0..3 {
                for b in 0..3 {
                    let row = ((bi + a) * dims[1] + (bj + b)) * dims[2] + bk;
                    for cc in 0..3 {
                        if wall && behind(&pl, Vec3::new(a as f32 - fx.x, b as f32 - fx.y, cc as f32 - fx.z)) { continue }
                        s += cg[row + cc] * (w[a].x * w[b].y * w[cc].z);
                    }
                }
            }
            let tot = s.element_sum();
            if tot <= 1e-6 {
                return;
            }
            let avg = s / tot;
            // todo el vecindario es del mismo fluido: nada que mezclar
            if pt.pure && avg[pt.mat as usize] > 0.9995 {
                return;
            }
            let mut mix = pt.mix + (avg - pt.mix) * rate;
            mix = mix.max(Vec4::ZERO);
            mix /= mix.element_sum().max(1e-6);
            let mut best = 0;
            for i in 1..NMAT {
                if mix[i] > mix[best] {
                    best = i;
                }
            }
            pt.mix = mix;
            pt.mat = best as u8;
            pt.pure = mix[best] > 0.9995;
        });
    }

    /// Avanza la espuma un cuadro: nace donde el agua rompe y luego la lleva el agua.
    fn step_foam(&mut self, frame: i32, frame_dt: f32) {
        // la rejilla guarda las velocidades del último subpaso y la ocupación
        let env = crate::foam::Env {
            grid: &self.grid, aux: &self.aux, sdf: &self.sdf, dyn_sdf: self.dyn_sdf.as_ref(),
            origin: self.origin, dx: self.dx, dims: self.dims, lim: self.lim, margin: MARGIN,
            gravity: self.p.gravity, stat: &self.stat, dynsurf: &self.dynsurf,
        };
        self.foam.step(&env, &self.parts, &self.fields, frame, frame_dt);
    }

    pub fn positions(&self) -> Vec<f32> {
        let mut o = Vec::with_capacity(self.parts.len() * 3);
        for p in &self.parts {
            o.extend_from_slice(&[p.x.x, p.x.y, p.x.z]);
        }
        o
    }

    pub fn velocities(&self) -> Vec<f32> {
        let mut o = Vec::with_capacity(self.parts.len() * 3);
        for p in &self.parts {
            o.extend_from_slice(&[p.v.x, p.v.y, p.v.z]);
        }
        o
    }

    /// Color de cada partícula (RGB 0-255): el de su fluido, o la mezcla.
    pub fn colors(&self) -> Vec<u8> {
        let cols: Vec<Vec3> = (0..NMAT).map(|i| Vec3::from(self.mats.get(i).unwrap_or(&self.mats[0]).color)).collect();
        let mut o = Vec::with_capacity(self.parts.len() * 3);
        for p in &self.parts {
            let c = if p.pure { cols[p.mat as usize] } else { cols[0] * p.mix.x + cols[1] * p.mix.y + cols[2] * p.mix.z + cols[3] * p.mix.w };
            o.extend_from_slice(&[(c.x.clamp(0.0, 1.0) * 255.0 + 0.5) as u8, (c.y.clamp(0.0, 1.0) * 255.0 + 0.5) as u8, (c.z.clamp(0.0, 1.0) * 255.0 + 0.5) as u8]);
        }
        o
    }

    /// Fracción de cada fluido por partícula (4 valores 0-255).
    pub fn mixes(&self) -> Vec<u8> {
        let mut o = Vec::with_capacity(self.parts.len() * 4);
        for p in &self.parts {
            for i in 0..4 {
                o.push((p.mix[i].clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
            }
        }
        o
    }

    /// Identificador estable de cada partícula (no cambia aunque se reordenen).
    pub fn ids(&self) -> Vec<u32> {
        self.parts.iter().map(|p| p.id).collect()
    }

    pub fn sound_speed(&self) -> f32 {
        self.cur_cs
    }

    /// Bytes que ocupa la simulación en memoria (rejilla + campos + partículas).
    pub fn memory_bytes(&self) -> usize {
        let n = self.grid.len();
        n * 16 + n * 25 + if self.dyn_sdf.is_some() { n * 38 } else { 0 }
            + (self.nrm.len() + self.vort.len() + self.aux.len() + self.cgrid.len()) * 16
            + self.fields.memory_bytes()
            + (self.parts.capacity() + self.scratch.capacity()) * std::mem::size_of::<Particle>()
            + self.parts.len() * 8
            + self.foam.memory_bytes()
    }
}

/// Material de una partícula: el de su fluido, o la mezcla de los que lleva.
#[inline]
fn pm_of(t: &[PM; NMAT], pt: &Particle) -> PM {
    if pt.pure {
        return t[pt.mat as usize];
    }
    let c = pt.mix;
    let bl = |f: fn(&PM) -> f32| f(&t[0]) * c.x + f(&t[1]) * c.y + f(&t[2]) * c.z + f(&t[3]) * c.w;
    let lnk = bl(|m| m.lnk);
    PM {
        rho: bl(|m| m.rho), mu: bl(|m| m.mu), ys: bl(|m| m.ys), k: lnk.exp(), n: bl(|m| m.n),
        relaxf: bl(|m| m.relaxf), coh: bl(|m| m.coh), ten_rate: bl(|m| m.ten_rate), flip: bl(|m| m.flip), lnk,
    }
}

#[inline]
fn node_of(x: Vec3, origin: Vec3, inv_dx: f32, dims: [usize; 3]) -> usize {
    let g = ((x - origin) * inv_dx).round();
    let i = (g.x.max(0.0) as usize).min(dims[0] - 1);
    let j = (g.y.max(0.0) as usize).min(dims[1] - 1);
    let k = (g.z.max(0.0) as usize).min(dims[2] - 1);
    (i * dims[1] + j) * dims[2] + k
}

/// Caras cercanas a una partícula, en celdas: la primera es el espejo; las demás
/// (rincones) solo cortan el paso a los nodos de detrás.
#[derive(Clone, Copy)]
struct Planes {
    n: [Vec3; 3],
    s: [f32; 3],
    cnt: usize,
}

/// ¿El nodo en `d` (respecto a la partícula, en celdas) queda detrás de alguna cara?
#[inline]
fn behind(pl: &Planes, d: Vec3) -> bool {
    (0..pl.cnt).any(|k| d.dot(pl.n[k]) + pl.s[k] < 0.0)
}

#[inline]
fn planes_of(pt: &Particle, inv_dx: f32) -> Planes {
    let mut p = Planes { n: [pt.cn, pt.c2n, pt.c3n], s: [pt.cd.max(0.0) * inv_dx, 0.0, 0.0], cnt: 1 };
    if pt.c2d < 1.5 / inv_dx {
        p.s[1] = pt.c2d.max(0.0) * inv_dx;
        p.cnt = 2;
        if pt.c3d < 1.5 / inv_dx {
            p.s[2] = pt.c3d.max(0.0) * inv_dx;
            p.cnt = 3;
        }
    }
    p
}

/// Vuelca una partícula en sus 27 nodos: momento `c + af·d` (d = posición del nodo
/// respecto a la partícula, en celdas; `c.w` es la masa) con los pesos por eje `w`.
/// Los nodos con peso cero no se tocan.
///
/// # Safety
/// Los nodos de `bs..bs+3` con peso no nulo deben ser de este hilo.
#[inline(always)]
unsafe fn splat(gp: *mut Vec4, ap: *mut Vec4, dims: [usize; 3], bs: [usize; 3], f: Vec3, w: &[Vec3; 3], c: Vec4, af: &Mat3) {
    let (ax, ay, az) = (af.x_axis.extend(0.0), af.y_axis.extend(0.0), af.z_axis.extend(0.0));
    for a in 0..3 {
        if w[a].x == 0.0 { continue }
        let ma = c + ax * (a as f32 - f.x);
        for b in 0..3 {
            let wab = w[a].x * w[b].y;
            if wab == 0.0 { continue }
            let mab = ma + ay * (b as f32 - f.y);
            let row = ((bs[0] + a) * dims[1] + (bs[1] + b)) * dims[2] + bs[2];
            for cc in 0..3 {
                let wt = wab * w[cc].z;
                if wt == 0.0 { continue }
                let mom = mab + az * (cc as f32 - f.z);
                *gp.add(row + cc) += mom * wt;
                if !ap.is_null() {
                    *ap.add(row + cc) += Vec4::new(0.0, 0.0, 0.0, wt);
                }
            }
        }
    }
}

/// Recoge de los 27 nodos: Σ w·v, Σ w·v⊗d y Σ w·aux (d en celdas).
#[inline(always)]
fn gather(grid: &[Vec4], aux: &[Vec4], dims: [usize; 3], bs: [usize; 3], f: Vec3, w: &[Vec3; 3]) -> (Vec3, Mat3, Vec4) {
    let has_aux = !aux.is_empty();
    let mut sv = Vec4::ZERO;
    let mut sa = Vec4::ZERO;
    let (mut cx, mut cy, mut cz) = (Vec4::ZERO, Vec4::ZERO, Vec4::ZERO);
    for a in 0..3 {
        if w[a].x == 0.0 { continue }
        for b in 0..3 {
            let wab = w[a].x * w[b].y;
            if wab == 0.0 { continue }
            let row = ((bs[0] + a) * dims[1] + (bs[1] + b)) * dims[2] + bs[2];
            for cc in 0..3 {
                let wt = wab * w[cc].z;
                if wt == 0.0 { continue }
                let wv = grid[row + cc] * wt;
                sv += wv;
                cx += wv * (a as f32 - f.x);
                cy += wv * (b as f32 - f.y);
                cz += wv * (cc as f32 - f.z);
                if has_aux {
                    sa += aux[row + cc] * wt;
                }
            }
        }
    }
    (sv.truncate(), Mat3::from_cols(cx.truncate(), cy.truncate(), cz.truncate()), sa)
}

/// Suma mínima a la diagonal de la dispersión de los nodos para que el ajuste nunca
/// amplifique ni endurezca el material más de la cuenta (ver `wall_fit`).
#[inline]
fn var_pad(var: &Mat3) -> f32 {
    let tr = var.x_axis.x + var.y_axis.y + var.z_axis.z;
    let det = var.determinant();
    let low = if det.is_finite() && det > 0.0 && tr > 1e-6 { 4.0 * det / (tr * tr) } else { 0.0 };
    (0.1 - low).max(0.0)
}

/// Pared alineada con un eje y sin rincones: los pesos cambian solo en ese eje.
struct AxisFit {
    k: usize,
    /// pesos de la partícula (nodos de detrás a cero), ya normalizados
    wr: [Vec3; 3],
    /// nodos, posición fraccionaria y pesos de la imagen en el espejo
    bm: [usize; 3],
    fm: Vec3,
    wm: [Vec3; 3],
    /// peso total del reflejo y su primer momento a lo largo del eje
    zm: f32,
    m1m: f32,
    /// centro de los nodos y diagonal de la inversa de su dispersión
    mbar: Vec3,
    vinv: Vec3,
}

#[inline]
fn axis_fit(gx: Vec3, bs: [usize; 3], fx: Vec3, w: &[Vec3; 3], pl: &Planes) -> Option<AxisFit> {
    if pl.cnt != 1 {
        return None;
    }
    let n = pl.n[0];
    let k = if n.x.abs() > 0.9999 { 0 } else if n.y.abs() > 0.9999 { 1 } else if n.z.abs() > 0.9999 { 2 } else { return None };
    let (sg, s0) = (n[k].signum(), pl.s[0]);
    // la partícula: nodos del lado de aquí
    let mut wr = *w;
    let (mut z, mut m1, mut m2) = (0.0f32, 0.0f32, 0.0f32);
    for a in 0..3 {
        let d = a as f32 - fx[k];
        if d * sg + s0 < 0.0 {
            wr[a][k] = 0.0;
        } else {
            let wt = w[a][k];
            z += wt;
            m1 += wt * d;
            m2 += wt * d * d;
        }
    }
    // su imagen al otro lado
    let gm = gx[k] - 2.0 * s0 * sg;
    let basem = (gm - 0.5).floor();
    let fmk = gm - basem;
    let w1 = [0.5 * (1.5 - fmk) * (1.5 - fmk), 0.75 - (fmk - 1.0) * (fmk - 1.0), 0.5 * (fmk - 0.5) * (fmk - 0.5)];
    let mut wm = *w;
    let (mut zm, mut m1m, mut m2m) = (0.0f32, 0.0f32, 0.0f32);
    let bk = bs[k] as isize;
    for a in 0..3 {
        let d = a as f32 - fmk;
        let i = basem as isize + a as isize;
        // solo nodos de este lado y que esta partícula puede escribir sin pisar a otro hilo
        if d * sg - s0 < 0.0 || i < bk - 1 || i > bk + 3 {
            wm[a][k] = 0.0;
        } else {
            let wt = w1[a];
            wm[a][k] = wt;
            zm += wt;
            m1m += wt * d;
            m2m += wt * d * d;
        }
    }
    // lejos de la cara el reflejo casi no pesa: se deja fuera (y se normaliza sin él)
    if zm < 0.03 * (z + zm) {
        zm = 0.0;
        m1m = 0.0;
        m2m = 0.0;
        for a in 0..3 {
            wm[a][k] = 0.0;
        }
    }
    // el reflejo de un nodo queda en −d respecto a la partícula
    m1 -= m1m;
    m2 += m2m;
    z += zm;
    if z <= 1e-9 {
        return None;
    }
    let iz = 1.0 / z;
    for a in 0..3 {
        wr[a][k] *= iz;
        wm[a][k] *= iz;
    }
    let mk = m1 * iz;
    let vk = (m2 * iz - mk * mk).max(0.0);
    let mut var = Mat3::from_diagonal(Vec3::splat(0.25));
    var.col_mut(k)[k] = vk;
    let add = var_pad(&var);
    let mut vinv = Vec3::splat(1.0 / (0.25 + add));
    vinv[k] = 1.0 / (vk + add);
    let mut mbar = Vec3::ZERO;
    mbar[k] = mk;
    let mut bm = bs;
    bm[k] = basem.max(0.0) as usize;
    let mut fm = fx;
    fm[k] = fmk;
    Some(AxisFit { k, wr, bm, fm, wm, zm: zm * iz, m1m: m1m * iz, mbar, vinv })
}

/// Recorre los nodos con los que intercambia una partícula pegada a una pared:
/// `real(nodo, peso, d)` para los de su lado y `mirror(nodo, peso, dm)` para los que
/// alcanza su imagen en el espejo (`dm` respecto a la imagen). Posiciones en celdas.
#[inline(always)]
fn wall_nodes(gx: Vec3, pl: &Planes, dims: [usize; 3], mut real: impl FnMut(usize, f32, Vec3), mut mirror: impl FnMut(usize, f32, Vec3)) {
    let (n, s0) = (pl.n[0], pl.s[0]);
    // ¿el nodo (posición respecto a la partícula) queda detrás de otra cara del rincón?
    let cut = |d: Vec3| -> bool {
        (pl.cnt > 1 && d.dot(pl.n[1]) + pl.s[1] < 0.0) || (pl.cnt > 2 && d.dot(pl.n[2]) + pl.s[2] < 0.0)
    };
    let base = (gx - Vec3::splat(0.5)).floor();
    let fx = gx - base;
    let w = weights(fx);
    let (bi, bj, bk) = (base.x as usize, base.y as usize, base.z as usize);
    for a in 0..3 {
        for b in 0..3 {
            let row = ((bi + a) * dims[1] + (bj + b)) * dims[2] + bk;
            for c in 0..3 {
                let d = Vec3::new(a as f32 - fx.x, b as f32 - fx.y, c as f32 - fx.z);
                let wt = w[a].x * w[b].y * w[c].z;
                // lado del nodo respecto a la cara
                if d.dot(n) + s0 < 0.0 || wt <= 0.0 || cut(d) { continue }
                real(row + c, wt, d);
            }
        }
    }
    // la imagen de la partícula al otro lado de la cara
    let shift = n * (2.0 * s0);
    let gxm = gx - shift;
    let basem = (gxm - Vec3::splat(0.5)).floor();
    let fxm = gxm - basem;
    let wm = weights(fxm);
    let (mi, mj, mk) = (basem.x as isize, basem.y as isize, basem.z as isize);
    let (bi, bj, bk) = (bi as isize, bj as isize, bk as isize);
    for a in 0..3isize {
        let i = mi + a;
        // solo nodos que esta partícula puede escribir sin pisar a otro hilo
        if i < bi - 1 || i > bi + 3 { continue }
        for b in 0..3isize {
            let j = mj + b;
            if j < bj - 1 || j > bj + 3 { continue }
            for c in 0..3isize {
                let k = mk + c;
                if k < bk - 1 || k > bk + 3 { continue }
                let dm = Vec3::new(a as f32 - fxm.x, b as f32 - fxm.y, c as f32 - fxm.z);
                let wt = wm[a as usize].x * wm[b as usize].y * wm[c as usize].z;
                if dm.dot(n) - s0 < 0.0 || wt <= 0.0 || cut(dm - shift) { continue }
                mirror((i as usize * dims[1] + j as usize) * dims[2] + k as usize, wt, dm);
            }
        }
    }
}

/// Ajuste lineal de los nodos de `wall_nodes`: peso total (inverso), centro y la
/// inversa de su dispersión. Con ellos el paso entre partículas y rejilla vale aunque
/// el núcleo esté cortado, y nunca gana energía.
struct WallFit {
    iz: f32,
    mbar: Vec3,
    vinv: Mat3,
}

#[inline]
fn wall_fit(gx: Vec3, pl: &Planes, dims: [usize; 3]) -> WallFit {
    let n = pl.n[0];
    let (mut z, mut m1, mut m2) = (0.0f32, Vec3::ZERO, Mat3::ZERO);
    let (mut z2, mut m12, mut m22) = (0.0f32, Vec3::ZERO, Mat3::ZERO);
    wall_nodes(gx, pl, dims, |_, wt, d| {
        z += wt;
        m1 += d * wt;
        m2 += Mat3::from_cols(d * d.x, d * d.y, d * d.z) * wt;
    }, |_, wt, dm| {
        z2 += wt;
        m12 += dm * wt;
        m22 += Mat3::from_cols(dm * dm.x, dm * dm.y, dm * dm.z) * wt;
    });
    // los nodos del reflejo están en R·dm respecto a la partícula
    let r = reflect_mat(n);
    z += z2;
    m1 += r * m12;
    m2 += r * m22 * r;
    if z <= 1e-9 {
        return WallFit { iz: 0.0, mbar: Vec3::ZERO, vinv: Mat3::ZERO };
    }
    let iz = 1.0 / z;
    let mbar = m1 * iz;
    // dispersión de los nodos alrededor de su centro. Si quedan casi en un plano se le
    // suma lo justo a la diagonal: el ajuste pierde algo de filo pero nunca amplifica
    // ni endurece el material más de la cuenta (el paso de tiempo sigue valiendo)
    let mut var = m2 * iz - Mat3::from_cols(mbar * mbar.x, mbar * mbar.y, mbar * mbar.z);
    let add = var_pad(&var);
    if add > 0.0 {
        var += Mat3::from_diagonal(Vec3::splat(add));
    }
    WallFit { iz, mbar, vinv: var.inverse() }
}

/// Filtro fino antes de consultar la malla: distancia sin signo interpolada entre los
/// 8 nodos vecinos. Si alguno queda fuera de la banda no se descarta nada.
#[inline]
fn near_enough(x: Vec3, r: f32, sdf: &Sdf, dsdf: Option<&Sdf>, origin: Vec3, inv_dx: f32, dims: [usize; 3]) -> bool {
    let g = (x - origin) * inv_dx;
    let b = g.floor();
    let (i, j, k) = (b.x as usize, b.y as usize, b.z as usize);
    if i + 1 >= dims[0] || j + 1 >= dims[1] || k + 1 >= dims[2] {
        return true;
    }
    let f = g - b;
    let mut est = 0.0f32;
    for a in 0..2 {
        for bb in 0..2 {
            for c in 0..2 {
                let id = ((i + a) * dims[1] + (j + bb)) * dims[2] + (k + c);
                let d = sdf.dist[id].min(dsdf.map_or(f32::INFINITY, |d| d.dist[id]));
                if !d.is_finite() {
                    return true;
                }
                est += d * (if a == 0 { 1.0 - f.x } else { f.x }) * (if bb == 0 { 1.0 - f.y } else { f.y }) * (if c == 0 { 1.0 - f.z } else { f.z });
            }
        }
    }
    est < r
}

/// Cómo se ve una velocidad en el espejo de la pared: la parte normal cambia de signo;
/// la tangencial se conserva si resbala (`beta` = 0) o se invierte si no desliza (1).
#[inline]
fn reflect_vel(n: Vec3, beta: f32) -> Mat3 {
    let k = 2.0 * (1.0 - beta);
    Mat3::from_diagonal(Vec3::splat(1.0 - 2.0 * beta)) - Mat3::from_cols(n * (k * n.x), n * (k * n.y), n * (k * n.z))
}

/// Reflexión respecto al plano de normal `n`.
#[inline]
fn reflect_mat(n: Vec3) -> Mat3 {
    Mat3::IDENTITY - Mat3::from_cols(n * (2.0 * n.x), n * (2.0 * n.y), n * (2.0 * n.z))
}

/// Contactos de un punto con las mallas (fijas o animadas): el más cercano y, si
/// está en un rincón, hasta dos caras más con otra orientación. De cada uno:
/// distancia a la cara con signo (los sólidos tienen dentro; las láminas, dos lados),
/// normal hacia el lado del punto y velocidad de la superficie ahí.
#[allow(clippy::too_many_arguments)]
fn contacts_at(x: Vec3, rq: f32, r_more: f32, seeds: [u32; 3], use_stat: bool, use_dyn: bool, quick: bool,
               stat: &Surface, statics: &[StaticCol], dynsurf: &Surface, movers: &[Mover], dx: f32) -> ([Contact; 3], usize) {
    const DYN: u32 = 1 << 31;
    let eps = 1e-5 * dx;
    let mut out = [Contact { d: f32::INFINITY, n: Vec3::ZERO, vc: Vec3::ZERO, ci: 0, tri: u32::MAX, thin: false }; 3];
    // normales de los contactos ya encontrados (la de contacto y la de la cara)
    let mut seen = [Vec3::ZERO; 6];
    let seed_of = |dynamic: bool| seeds.iter().copied().find(|&t| t != u32::MAX && (t & DYN != 0) == dynamic).map_or(u32::MAX, |t| t & !DYN);
    let finish = |surf: &Surface, dynamic: bool, h: crate::mesh::Hit| -> Option<(Contact, Vec3)> {
        let c = surf.cid[h.tri as usize] as usize;
        let (thin, margin, off) = if dynamic { (movers[c].thin, movers[c].props.margin, statics.len()) } else { (statics[c].thin, statics[c].props.margin, 0) };
        let dvec = x - h.q;
        let d0 = h.d2.sqrt();
        let (d, n) = if thin {
            (d0, if d0 > eps { dvec / d0 } else { surf.face_normal(h.tri) })
        } else {
            let pn = surf.pseudo_normal(h.tri, h.feat);
            let sg = if dvec.dot(pn) < 0.0 { -1.0 } else { 1.0 };
            (sg * d0, if d0 > eps { dvec / d0 * sg } else { pn.normalize_or_zero() })
        };
        if n == Vec3::ZERO {
            return None;
        }
        let tri = h.tri | if dynamic { DYN } else { 0 };
        Some((Contact { d: d - margin, n, vc: surf.velocity_at(h.tri, h.q), ci: (off + c) as u16, tri, thin }, surf.face_normal(h.tri)))
    };
    // 1) lo más cercano de cada superficie (fija y animada), cada una por su lado: así
    //    un objeto que empuja contra una pared no hace perder de vista a la pared
    let first = |surf: &Surface, dynamic: bool| -> Option<(Contact, Vec3)> {
        let sd = seed_of(dynamic);
        // el punto sigue enfrente del mismo triángulo: no hay que recorrer el árbol
        let h = match if quick { surf.on_face(x, rq, sd) } else { None } {
            Some(h) => h,
            None => surf.closest_from(x, rq, sd)?,
        };
        finish(surf, dynamic, h)
    };
    let a = if stat.is_empty() || !use_stat { None } else { first(stat, false) };
    let b = if dynsurf.is_empty() || !use_dyn { None } else { first(dynsurf, true) };
    let (p0, p1) = match (a, b) {
        (Some(a), Some(b)) => if b.0.d < a.0.d { (Some(b), Some(a)) } else { (Some(a), Some(b)) },
        (a, b) => (a.or(b), None),
    };
    let Some((c0, f0)) = p0 else { return (out, 0) };
    out[0] = c0;
    let mut cnt = 1;
    seen[0] = c0.n;
    seen[1] = f0;
    let mut nseen = 2;
    // si la más cercana ya está lejos, las demás también
    if c0.d > r_more.max(1.55 * dx) {
        return (out, 1);
    }
    if let Some((c1, f1)) = p1 {
        if c1.d < 1.55 * dx {
            out[1] = c1;
            cnt = 2;
            seen[2] = c1.n;
            seen[3] = f1;
            nseen = 4;
        }
    }
    // 2) en rincones: otras caras orientadas distinto y con el punto justo enfrente
    if r_more > 0.0 {
        while cnt < 3 {
            let seed = seeds[cnt];
            // sin cara conocida de antes, solo se busca una nueva uno de cada cuatro subpasos
            if quick && seed == u32::MAX {
                break;
            }
            let prev = &seen[..nseen];
            let more = |surf: &Surface, dynamic: bool| -> Option<(Contact, Vec3)> {
                let sd = if seed != u32::MAX && (seed & DYN != 0) == dynamic { seed & !DYN } else { u32::MAX };
                let pre = |t: u32| {
                    let f = surf.face_normal(t);
                    !prev.iter().any(|p| p.dot(f).abs() > 0.7)
                };
                let post = |t: u32, q: Vec3, _: u8| {
                    let f = surf.face_normal(t);
                    let dv = x - q;
                    let l2 = dv.length_squared();
                    l2 < eps * eps || dv.dot(f).abs() > 0.94 * l2.sqrt()
                };
                let h = match if quick && sd != u32::MAX && pre(sd) { surf.on_face(x, r_more, sd).filter(|h| post(h.tri, h.q, h.feat)) } else { None } {
                    Some(h) => h,
                    None => surf.closest_where(x, r_more, sd, pre, post)?,
                };
                finish(surf, dynamic, h)
            };
            let a = if stat.is_empty() || !use_stat { None } else { more(stat, false) };
            let b = if dynsurf.is_empty() || !use_dyn { None } else { more(dynsurf, true) };
            let best = match (a, b) {
                (Some(a), Some(b)) => Some(if b.0.d < a.0.d { b } else { a }),
                (a, b) => a.or(b),
            };
            let Some((c, f)) = best else { break };
            out[cnt] = c;
            cnt += 1;
            if nseen < 6 {
                seen[nseen] = f;
                nseen += 1;
            }
        }
    }
    (out, cnt)
}

/// Estiramiento de volumen máximo (cohesión): tensión permitida proporcional al
/// umbral o a la viscosidad, lo que sea mayor, más la presión capilar. El yogurt no se encoge en bolita
/// y un chorro viscoso aguanta estirarse en hilo.
#[inline]
fn max_j(m: &PM, cap: f32, kappa: f32) -> f32 {
    let sigma_t = m.coh * (3.4641 * m.ys).max(m.k * m.ten_rate) + 1.0 + cap;
    (1.0 + 2.0 * sigma_t / kappa).sqrt()
}

/// Recorre las filas (4 nodos contiguos en Z) de un bloque; pasa el índice del primer nodo.
#[inline]
pub(crate) fn for_block_rows(b: usize, nb: [usize; 3], dims: [usize; 3], mut f: impl FnMut(usize)) {
    let bk = b % nb[2];
    let bj = (b / nb[2]) % nb[1];
    let bi = b / (nb[1] * nb[2]);
    for i in bi * B..bi * B + B {
        for j in bj * B..bj * B + B {
            f((i * dims[1] + j) * dims[2] + bk * B);
        }
    }
}

/// pegajosidad 0 = desliza libre, 1 = sin deslizamiento (factor por subpaso, independiente del dt)
fn sk(s: f32, dt: f32) -> f32 {
    if s >= 0.999 { 0.0 } else { (-(-(1.0 - s.max(0.0)).ln()) * 2400.0 * dt).exp() }
}

/// Dirección aleatoria dentro de un cono de medio ángulo `spread` alrededor de `d`.
/// Confinamiento de vorticidad (Fedkiw et al. 2001) sobre la rejilla ya actualizada:
/// f = ε·dx·(N × ω), N = ∇|ω| / |∇|ω||. Devuelve los remolinos pequeños que borra la
/// interpolación partícula–rejilla. Solo en nodos con fluido alrededor y lejos de paredes.
#[allow(clippy::too_many_arguments)]
fn confine_vorticity(grid: &mut [Vec4], aux: &mut [Vec4], vort: &mut [Vec4], active: &[u32], sdf: &Sdf, dsdf: Option<&Sdf>,
                     dims: [usize; 3], nb: [usize; 3], dx: f32, dt: f32, eps: f32, has_aux: bool) {
    let (sy, sx) = (dims[2], dims[1] * dims[2]);
    let half = 0.5 / dx;
    let n_all = grid.len();
    let inside = |id: usize| id >= sx + sy + 1 && id + sx + sy + 1 < n_all;
    {
        let grid = &*grid;
        let vp = GridPtr(vort.as_mut_ptr());
        active.par_iter().with_min_len(16).for_each(|&b| {
            let vp = &vp;
            for_block_rows(b as usize, nb, dims, |row| {
                for id in row..row + B {
                    let mut out = Vec4::ZERO;
                    if inside(id) && grid[id].w > 0.0 {
                        let ok = [id + sx, id - sx, id + sy, id - sy, id + 1, id - 1].iter().all(|&j| grid[j].w > 0.0);
                        if ok {
                            let v = |j: usize| grid[j].truncate();
                            let (xp, xm, yp, ym, zp, zm) = (v(id + sx), v(id - sx), v(id + sy), v(id - sy), v(id + 1), v(id - 1));
                            let w = Vec3::new(
                                (yp.z - ym.z) - (zp.y - zm.y),
                                (zp.x - zm.x) - (xp.z - xm.z),
                                (xp.y - xm.y) - (yp.x - ym.x),
                            ) * half;
                            // marca: w > 0 = calculado (aunque |ω| sea 0)
                            out = w.extend(w.length() + 1e-30);
                        }
                    }
                    // SAFETY: los bloques no se solapan
                    unsafe { *vp.0.add(id) = out };
                }
            });
        });
    }
    let vort = &*vort;
    let gp = GridPtr(grid.as_mut_ptr());
    let ap = GridPtr(if has_aux { aux.as_mut_ptr() } else { std::ptr::null_mut() });
    let k = eps * dx * dt;
    active.par_iter().with_min_len(16).for_each(|&b| {
        let (gp, ap) = (&gp, &ap);
        for_block_rows(b as usize, nb, dims, |row| {
            for id in row..row + B {
                let q = vort[id];
                if q.w <= 0.0 || !inside(id) {
                    continue;
                }
                // junto a un colisionador no (ahí manda el contacto)
                let phi = sdf.phi[id].min(dsdf.map_or(f32::INFINITY, |d| d.phi[id]));
                if phi < 1.5 * dx {
                    continue;
                }
                // vecinas sin cálculo (sin fluido o en bloques sin limpiar): como el centro
                let m = |j: usize| if vort[j].w > 0.0 { vort[j].w } else { q.w };
                let eta = Vec3::new(m(id + sx) - m(id - sx), m(id + sy) - m(id - sy), m(id + 1) - m(id - 1));
                let l = eta.length();
                if l < 1e-12 {
                    continue;
                }
                let dv = (eta / l).cross(q.truncate()) * k;
                // SAFETY: cada nodo lo escribe solo su bloque
                unsafe {
                    let g = &mut *gp.0.add(id);
                    *g = (g.truncate() + dv).extend(g.w);
                    if has_aux {
                        let a = &mut *ap.0.add(id);
                        *a = (a.truncate() + dv).extend(a.w);
                    }
                }
            }
        });
    });
}

fn cone(d: Vec3, spread: f32, rng: &mut Rng) -> Vec3 {
    if spread <= 1e-5 {
        return d;
    }
    let (u, w) = d.any_orthonormal_pair();
    let cos_t = 1.0 - rng.f() * (1.0 - spread.min(3.1).cos());
    let sin_t = (1.0 - cos_t * cos_t).max(0.0).sqrt();
    let ph = rng.f() * std::f32::consts::TAU;
    d * cos_t + (u * ph.cos() + w * ph.sin()) * sin_t
}

#[inline]
pub(crate) fn weights(fx: Vec3) -> [Vec3; 3] {
    let a = Vec3::splat(1.5) - fx;
    let b = fx - Vec3::ONE;
    let c = fx - Vec3::splat(0.5);
    [a * a * 0.5, Vec3::splat(0.75) - b * b, c * c * 0.5]
}

/// Retorno plástico Herschel-Bulkley sobre be_bar, calibrado en cizalla simple:
/// τ = τy + K·γ̇ⁿ  (τy y K son los que mediría un reómetro).
/// Con ŝ = |s| (norma del desviador), ŝ = √2·τ y |D| = γ̇/√2:
///   u = ŝ − √2·τy resuelve  u − U + √2·μ̂·dt·(u / (√2·K))^(1/n) = 0,  u en [0, U].
pub fn plastic(be: Mat3A, mu: f32, ys: f32, k: f32, n: f32, dt: f32, relax: f32) -> Mat3A {
    const SQRT2: f32 = std::f32::consts::SQRT_2;
    let tr = be.x_axis.x + be.y_axis.y + be.z_axis.z;
    let iso = Mat3A::from_diagonal(Vec3::splat(tr / 3.0));
    // relajación tipo Maxwell: la deformación elástica se va liberando
    let dev = (be - iso) * relax;
    let be = dev + iso;
    let s_tr = frob(dev) * mu;
    let ty = SQRT2 * ys;
    if s_tr <= ty || s_tr < 1e-12 {
        return be;
    }
    let mu_hat = mu * tr / 3.0;
    let big_u = s_tr - ty;
    let a = SQRT2 * mu_hat * dt;
    let kk = SQRT2 * k;
    let u = if (n - 1.0).abs() < 1e-4 {
        big_u / (1.0 + a / kk)
    } else {
        let pw = 1.0 / n;
        // arranque: la raíz sin el término lineal (cota superior cuando domina la viscosidad);
        // ahí (u/kk)^(1/n) = U/a exacto, sin calcular potencias
        let stiff = kk * (big_u / a).powf(n);
        let (mut u, mut t) = if stiff < big_u { (stiff, big_u / a) } else { (big_u, (big_u / kk).powf(pw)) };
        let (mut lo, mut hi) = (0.0f32, big_u);
        for it in 0..10 {
            if it > 0 {
                t = (u / kk).powf(pw);
            }
            let h = u - big_u + a * t;
            if h > 0.0 { hi = u } else { lo = u }
            if h.abs() <= 2e-4 * big_u {
                break;
            }
            let dh = 1.0 + a * pw * t / u.max(1e-30);
            let mut un = u - h / dh;
            if !(un > lo && un < hi) {
                un = 0.5 * (lo + hi);
            }
            u = un;
        }
        u
    };
    let s = ty + u;
    let mut out = dev * (s / s_tr) + iso;
    // mantener det(be_bar) = 1
    let d = out.determinant();
    if d > 1e-6 {
        out = out * d.cbrt().recip();
    } else {
        out = Mat3A::IDENTITY;
    }
    out
}

#[inline]
fn frob(m: Mat3A) -> f32 {
    (m.x_axis.length_squared() + m.y_axis.length_squared() + m.z_axis.length_squared()).sqrt()
}
