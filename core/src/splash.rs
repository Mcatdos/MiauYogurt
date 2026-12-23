//! Mallador alterno: splashsurf (InteractiveComputerGraphics, MIT).
//!
//! Densidad SPH en una rejilla dispersa + marching cubes en la banda de la superficie, y
//! después el mismo posproceso que recomienda su programa de línea de comandos: limpieza de
//! triángulos malos de marching cubes, quitar "percebes", pesos de suavizado según cuántas
//! vecinas tiene cada zona (las gotas sueltas no se encogen) y suavizado laplaciano.
//!
//! splashsurf está calibrado para partículas SPH; aquí el radio de partícula sale del volumen
//! de cada partícula de MiauYogurt (separación³), que es lo que recomienda su documentación
//! para partículas de otro origen.

use crate::surface::SurfMesh;
use glam::Vec3;
use splashsurf_lib::nalgebra::Vector3;
use splashsurf_lib::sph_interpolation::SphInterpolator;
use splashsurf_lib::mesh::Mesh3d;
use splashsurf_lib::{postprocessing, Parameters};

#[derive(Clone, Copy, Debug)]
pub struct SplashParams {
    /// separación entre partículas (m)
    pub spacing: f32,
    /// longitud de suavizado, relativa al radio de partícula (splashsurf: 1.2–2.2)
    pub smoothing_length: f32,
    /// arista de los cubos, relativa al radio de partícula (splashsurf: 0.45 fino, 1.1 grueso)
    pub cube_size: f32,
    /// umbral de la isosuperficie relativo a la densidad de reposo
    pub iso: f32,
    /// pasadas de suavizado laplaciano
    pub smooth_iters: u32,
    /// pesos de suavizado por vecinas (protege gotas y detalles sueltos)
    pub weights: bool,
    /// normalización de los pesos (vecinas ponderadas a partir de las que se suaviza del todo)
    pub weights_norm: f32,
    /// limpieza de triángulos de marching cubes y "percebes"
    pub cleanup: bool,
    /// quitar burbujas internas (cáscaras cerradas con volumen negativo): con materiales
    /// translúcidos se ven como manchas
    pub remove_voids: bool,
}

impl Default for SplashParams {
    fn default() -> Self {
        SplashParams { spacing: 0.01, smoothing_length: 2.0, cube_size: 0.75, iso: 0.5, smooth_iters: 25,
                       weights: true, weights_norm: 13.0, cleanup: true, remove_voids: true }
    }
}

pub fn surface(pos: &[Vec3], vel: &[Vec3], col: &[[u8; 3]], p: &SplashParams) -> Result<SurfMesh, String> {
    surface_with_drops(pos, vel, col, p, 0, 1)
}

/// Como `surface`, pero los grupos de hasta `cut` partículas salen como gotas finas.
pub fn surface_with_drops(pos: &[Vec3], vel: &[Vec3], col: &[[u8; 3]], p: &SplashParams, cut: usize, split: u32)
                          -> Result<SurfMesh, String> {
    if pos.is_empty() || p.spacing <= 0.0 {
        return Ok(SurfMesh::default());
    }
    if cut > 0 {
        let mask = crate::surface::spray_mask(pos, p.spacing, cut);
        if mask.iter().any(|&m| m) {
            let kp: Vec<Vec3> = pos.iter().zip(&mask).filter(|(_, &m)| !m).map(|(x, _)| *x).collect();
            let kv: Vec<Vec3> = if vel.is_empty() { Vec::new() } else { vel.iter().zip(&mask).filter(|(_, &m)| !m).map(|(x, _)| *x).collect() };
            let kc: Vec<[u8; 3]> = if col.is_empty() { Vec::new() } else { col.iter().zip(&mask).filter(|(_, &m)| !m).map(|(c, _)| *c).collect() };
            let mut m = if kp.is_empty() { SurfMesh::default() } else { surface_with_drops(&kp, &kv, &kc, p, 0, 1)? };
            m.drops = crate::surface::make_drops(pos, vel, col, &mask, p.spacing, split);
            return Ok(m);
        }
    }
    // radio de una esfera con el volumen de una partícula
    let r = p.spacing * (3.0 / (4.0 * std::f32::consts::PI)).cbrt();
    let pts: Vec<Vector3<f32>> = pos.iter().map(|v| Vector3::new(v.x, v.y, v.z)).collect();
    let mut prm = Parameters::<f32>::new(r, 2.0 * p.smoothing_length * r, p.cube_size * r);
    prm.iso_surface_threshold = p.iso;
    prm.enable_multi_threading = true;
    prm.global_neighborhood_list = p.weights;
    let rec = splashsurf_lib::reconstruct_surface::<i64, f32>(&pts, &prm).map_err(|e| format!("splashsurf: {e}"))?;
    let mut mesh = rec.mesh.clone();
    if mesh.triangles.is_empty() {
        return Ok(SurfMesh::default());
    }

    let mut conn = None;
    if p.cleanup {
        let _ = postprocessing::marching_cubes_cleanup(&mut mesh, &rec.grid, None, 5, false);
        conn = Some(postprocessing::decimation(&mut mesh, false));
    }

    // el interpolador SPH de splashsurf (pesos, velocidad y color en los vértices)
    let need_interp = p.weights || !vel.is_empty() || !col.is_empty();
    let interp = match (&rec.particle_densities, need_interp) {
        (Some(dens), true) if dens.len() == pts.len() => {
            let vol = 4.0 / 3.0 * std::f32::consts::PI * r * r * r;
            Some(SphInterpolator::new(&pts, dens, vol * prm.rest_density, prm.compact_support_radius))
        }
        _ => None,
    };

    if p.smooth_iters > 0 {
        let conn = conn.take().unwrap_or_else(|| mesh.vertex_vertex_connectivity());
        let weights: Vec<f32> = match (&rec.particle_neighbors, &interp, p.weights) {
            (Some(nl), Some(it), true) => {
                let r2 = prm.compact_support_radius * prm.compact_support_radius;
                use rayon::prelude::*;
                let wn: Vec<f32> = nl
                    .par_iter()
                    .enumerate()
                    .map(|(i, l)| l.iter().map(|&j| 1.0 - ((pts[i] - pts[j]).norm_squared() / r2).clamp(0.0, 1.0)).sum())
                    .collect();
                it.interpolate_scalar_quantity(&wn, &mesh.vertices, true)
                    .into_iter()
                    .map(|n| {
                        let x = (n.max(0.0) / p.weights_norm.max(1e-3)).min(1.0);
                        x.powi(5) * 6.0 - x.powi(4) * 15.0 + x.powi(3) * 10.0
                    })
                    .collect()
            }
            _ => vec![1.0; mesh.vertices.len()],
        };
        postprocessing::par_laplacian_smoothing_inplace(&mut mesh, &conn, p.smooth_iters as usize, 1.0, &weights);
    }

    if p.remove_voids {
        remove_voids(&mut mesh.vertices, &mut mesh.triangles);
    }

    let mut out = SurfMesh {
        verts: mesh.vertices.iter().map(|v| Vec3::new(v.x, v.y, v.z)).collect(),
        tris: mesh.triangles.iter().map(|t| [t[0] as u32, t[1] as u32, t[2] as u32]).collect(),
        ..Default::default()
    };
    if let Some(it) = &interp {
        if !vel.is_empty() {
            let q: Vec<Vector3<f32>> = vel.iter().map(|v| Vector3::new(v.x, v.y, v.z)).collect();
            out.vel = it.interpolate_vector_quantity(&q, &mesh.vertices, true)
                .into_iter()
                .map(|v| if v.iter().all(|x| x.is_finite()) { Vec3::new(v.x, v.y, v.z) } else { Vec3::ZERO })
                .collect();
        }
        if !col.is_empty() {
            let q: Vec<Vector3<f32>> = col.iter().map(|c| Vector3::new(c[0] as f32, c[1] as f32, c[2] as f32)).collect();
            // con corrección de primer orden (normaliza por la suma de pesos): sin ella el color
            // se oscurece cerca de la superficie, donde faltan vecinas
            out.col = it.interpolate_vector_quantity(&q, &mesh.vertices, true)
                .into_iter()
                .map(|c| [c.x.round().clamp(0.0, 255.0) as u8, c.y.round().clamp(0.0, 255.0) as u8, c.z.round().clamp(0.0, 255.0) as u8])
                .collect();
        }
    }
    Ok(out)
}

/// Quita las piezas cerradas con volumen negativo (huecos dentro del fluido) y los vértices sueltos.
fn remove_voids(verts: &mut Vec<Vector3<f32>>, tris: &mut Vec<[usize; 3]>) {
    let n = verts.len();
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(p: &mut [usize], mut x: usize) -> usize {
        while p[x] != x {
            p[x] = p[p[x]];
            x = p[x];
        }
        x
    }
    for t in tris.iter() {
        for k in 1..3 {
            let (a, b) = (find(&mut parent, t[0]), find(&mut parent, t[k]));
            if a != b {
                parent[a] = b;
            }
        }
    }
    let mut vol = std::collections::HashMap::<usize, f64>::new();
    for t in tris.iter() {
        let (a, b, c) = (verts[t[0]], verts[t[1]], verts[t[2]]);
        let v = a.cast::<f64>().dot(&b.cast::<f64>().cross(&c.cast::<f64>())) / 6.0;
        *vol.entry(find(&mut parent, t[0])).or_insert(0.0) += v;
    }
    let before = tris.len();
    tris.retain(|t| vol.get(&find(&mut parent, t[0])).copied().unwrap_or(0.0) >= 0.0);
    if tris.len() == before {
        return;
    }
    // compactar vértices
    let mut map = vec![usize::MAX; n];
    let mut nv = Vec::with_capacity(n);
    for t in tris.iter_mut() {
        for k in t.iter_mut() {
            if map[*k] == usize::MAX {
                map[*k] = nv.len();
                nv.push(verts[*k]);
            }
            *k = map[*k];
        }
    }
    *verts = nv;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sphere_closed_and_volume() {
        let d = 0.01;
        let mut pts = Vec::new();
        let n = 16;
        for k in -n..=n {
            for j in -n..=n {
                for i in -n..=n {
                    let p = Vec3::new(i as f32, j as f32, k as f32) * d;
                    if p.length() < 0.15 {
                        pts.push(p);
                    }
                }
            }
        }
        let m = surface(&pts, &[], &[], &SplashParams { spacing: d, ..Default::default() }).unwrap();
        let vol: f32 = m.tris.iter().map(|t| {
            let (a, b, c) = (m.verts[t[0] as usize], m.verts[t[1] as usize], m.verts[t[2] as usize]);
            a.dot(b.cross(c)) / 6.0
        }).sum();
        let want = pts.len() as f32 * d * d * d;
        println!("splashsurf: {} verts, {} tris, volumen {:.4} de {:.4} ({:.3})", m.verts.len(), m.tris.len(), vol, want, vol / want);
        assert!(m.tris.len() > 100);
        assert!(vol.abs() / want > 0.7 && vol.abs() / want < 1.4);
    }
}
