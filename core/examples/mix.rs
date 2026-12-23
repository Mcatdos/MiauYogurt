// Dos (o más) fluidos distintos en el mismo dominio: se empujan, flotan o se hunden
// según su densidad y, si hay difusión, se mezclan.
//   cargo run --release --example mix -- [res] [cuadros]     DIFF=2e-5 (m²/s; 0 = no se mezclan)
//   CASE=pour  : un chorro de líquido espeso cae en un vaso de agua
//   CASE=layers: aceite (ligero) debajo y agua encima: se dan la vuelta
//   CASE=side  : agua y "moco" lado a lado en una cubeta, se rompe la presa entre ellos
use glam::Vec3;
use miauyogurt_core::mesh::Tri;
use miauyogurt_core::sim::{ColProps, Material, Params, Sim};
use std::io::Write;

fn quad(a: Vec3, b: Vec3, c: Vec3, d: Vec3) -> Vec<Tri> { vec![[a, b, c], [a, c, d]] }
fn bx(lo: Vec3, hi: Vec3) -> Vec<Tri> {
    let p = |x: f32, y: f32, z: f32| Vec3::new(if x > 0.5 { hi.x } else { lo.x }, if y > 0.5 { hi.y } else { lo.y }, if z > 0.5 { hi.z } else { lo.z });
    let mut t = vec![];
    t.extend(quad(p(0.,0.,0.), p(0.,1.,0.), p(1.,1.,0.), p(1.,0.,0.)));
    t.extend(quad(p(0.,0.,1.), p(1.,0.,1.), p(1.,1.,1.), p(0.,1.,1.)));
    t.extend(quad(p(0.,0.,0.), p(1.,0.,0.), p(1.,0.,1.), p(0.,0.,1.)));
    t.extend(quad(p(0.,1.,0.), p(0.,1.,1.), p(1.,1.,1.), p(1.,1.,0.)));
    t.extend(quad(p(0.,0.,0.), p(0.,0.,1.), p(0.,1.,1.), p(0.,1.,0.)));
    t.extend(quad(p(1.,0.,0.), p(1.,1.,0.), p(1.,1.,1.), p(1.,0.,1.)));
    t
}
/// Cubeta abierta por arriba hecha de láminas.
fn tank(lo: Vec3, hi: Vec3) -> Vec<Tri> {
    let p = |x: f32, y: f32, z: f32| Vec3::new(if x > 0.5 { hi.x } else { lo.x }, if y > 0.5 { hi.y } else { lo.y }, if z > 0.5 { hi.z } else { lo.z });
    let mut t = vec![];
    t.extend(quad(p(0.,0.,0.), p(1.,0.,0.), p(1.,1.,0.), p(0.,1.,0.)));
    t.extend(quad(p(0.,0.,0.), p(0.,0.,1.), p(1.,0.,1.), p(1.,0.,0.)));
    t.extend(quad(p(1.,0.,0.), p(1.,0.,1.), p(1.,1.,1.), p(1.,1.,0.)));
    t.extend(quad(p(1.,1.,0.), p(1.,1.,1.), p(0.,1.,1.), p(0.,1.,0.)));
    t.extend(quad(p(0.,1.,0.), p(0.,1.,1.), p(0.,0.,1.), p(0.,0.,0.)));
    t
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let res: usize = a.get(1).map(|s| s.parse().unwrap()).unwrap_or(64);
    let frames: i32 = a.get(2).map(|s| s.parse().unwrap()).unwrap_or(72);
    let case = std::env::var("CASE").unwrap_or("pour".into());
    let mut p = Params::water();
    p.diffusion = 2.0e-5;
    let p = p.env();
    let water = p.material();
    let thick = Material { density: 1400.0, consistency: 8.0, yield_stress: 0.0, flow_index: 1.0, cohesion: 1.0, flip: 0.0,
                           adhesion: 0.3, stickiness: 0.6, friction: 0.3, color: [0.95, 0.25, 0.05], ..water };
    let oil = Material { density: 800.0, consistency: 0.05, color: [0.95, 0.8, 0.1], ..water };
    let snot = Material { density: 1050.0, consistency: 15.0, yield_stress: 3.0, flow_index: 0.6, shear_modulus: 300.0, relax_time: 1.5,
                          cohesion: 1.0, adhesion: 0.6, stickiness: 0.8, friction: 0.4, flip: 0.0, color: [0.45, 0.85, 0.25], ..water };
    let mut sim = Sim::new(Vec3::new(-0.11, -0.06, -0.01), Vec3::new(0.22, 0.12, 0.26), res, p);
    sim.add_collider(&tank(Vec3::new(-0.10, -0.05, 0.0), Vec3::new(0.10, 0.05, 0.24)), false, ColProps::default());
    match case.as_str() {
        "pour" => {
            sim.add_source(&bx(Vec3::new(-0.095, -0.045, 0.005), Vec3::new(0.095, 0.045, 0.07)), Vec3::ZERO, 1, 1, false, None, Vec3::ZERO, 0.0, 0.0, 0.0);
            let s = sim.add_source(&bx(Vec3::new(-0.015, -0.015, 0.20), Vec3::new(0.015, 0.015, 0.22)), Vec3::ZERO, 4, 40, true, None, Vec3::NEG_Z, 0.8, 0.0, 0.0);
            let m = sim.add_material(thick).unwrap();
            sim.set_source_fluid(s, m);
        }
        "layers" => {
            let s = sim.add_source(&bx(Vec3::new(-0.095, -0.045, 0.005), Vec3::new(0.095, 0.045, 0.05)), Vec3::ZERO, 1, 1, false, None, Vec3::ZERO, 0.0, 0.0, 0.0);
            let m = sim.add_material(oil).unwrap();
            sim.set_source_fluid(s, m);
            sim.add_source(&bx(Vec3::new(-0.095, -0.045, 0.052), Vec3::new(0.095, 0.045, 0.10)), Vec3::ZERO, 1, 1, false, None, Vec3::ZERO, 0.0, 0.0, 0.0);
        }
        _ => {
            sim.add_source(&bx(Vec3::new(-0.095, -0.045, 0.005), Vec3::new(-0.002, 0.045, 0.10)), Vec3::ZERO, 1, 1, false, None, Vec3::ZERO, 0.0, 0.0, 0.0);
            let s = sim.add_source(&bx(Vec3::new(0.002, -0.045, 0.005), Vec3::new(0.095, 0.045, 0.10)), Vec3::ZERO, 1, 1, false, None, Vec3::ZERO, 0.0, 0.0, 0.0);
            let m = sim.add_material(snot).unwrap();
            sim.set_source_fluid(s, m);
        }
    }
    let out = std::env::var("OUT").unwrap_or(format!("/tmp/mix_{case}"));
    std::fs::create_dir_all(&out).unwrap();
    let t0 = std::time::Instant::now();
    for f in 1..=frames {
        let st = sim.step_frame(f, 1.0 / 24.0);
        std::fs::File::create(format!("{out}/{f:04}.bin")).unwrap().write_all(&sim.positions().iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>()).unwrap();
        std::fs::File::create(format!("{out}/{f:04}.col")).unwrap().write_all(&sim.colors()).unwrap();
        if f % 12 == 0 || f == frames {
            // cuánto se han mezclado, y la altura media de cada fluido
            let n = sim.parts.len().max(1) as f32;
            let mixed = sim.parts.iter().filter(|q| !q.pure).count() as f32 / n;
            let zmean = |k: usize| { let (mut s, mut w) = (0.0, 0.0); for q in &sim.parts { s += q.x.z * q.mix[k]; w += q.mix[k]; } if w > 0.0 { s / w } else { f32::NAN } };
            let tot: Vec<f32> = (0..2).map(|k| sim.parts.iter().map(|q| q.mix[k]).sum::<f32>()).collect();
            let bad = sim.parts.iter().any(|q| !q.x.is_finite() || !q.v.is_finite());
            let vmax = sim.parts.iter().map(|q| q.v.length()).fold(0.0, f32::max);
            eprintln!("f{f} n={} subpasos={st} mezcladas={:.0}% z medio: A {:.3} B {:.3}  cantidad A {:.0} B {:.0} vmax={vmax:.2} nan={bad} t={:.0}s perfil={:.1?}",
                sim.parts.len(), mixed * 100.0, zmean(0), zmean(1), tot[0], tot[1], t0.elapsed().as_secs_f64(), sim.prof);
        }
    }
}
