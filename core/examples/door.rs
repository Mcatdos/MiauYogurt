// Yogurt empujado hacia una puerta con hueco abajo; cuenta cuánto pasa.
use glam::Vec3;
use miauyogurt_core::mesh::Tri;
use miauyogurt_core::sim::{ColProps, Params, Sim};
use std::io::Write;
fn bx(lo: Vec3, hi: Vec3) -> Vec<Tri> {
    let q = |a: Vec3, b: Vec3, c: Vec3, d: Vec3| vec![[a, b, c], [a, c, d]];
    let p = |x: f32, y: f32, z: f32| Vec3::new(if x > 0.5 { hi.x } else { lo.x }, if y > 0.5 { hi.y } else { lo.y }, if z > 0.5 { hi.z } else { lo.z });
    let mut t = vec![];
    t.extend(q(p(0.,0.,0.), p(0.,1.,0.), p(1.,1.,0.), p(1.,0.,0.))); t.extend(q(p(0.,0.,1.), p(1.,0.,1.), p(1.,1.,1.), p(0.,1.,1.)));
    t.extend(q(p(0.,0.,0.), p(1.,0.,0.), p(1.,0.,1.), p(0.,0.,1.))); t.extend(q(p(0.,1.,0.), p(0.,1.,1.), p(1.,1.,1.), p(1.,1.,0.)));
    t.extend(q(p(0.,0.,0.), p(0.,0.,1.), p(0.,1.,1.), p(0.,1.,0.))); t.extend(q(p(1.,0.,0.), p(1.,1.,0.), p(1.,1.,1.), p(1.,0.,1.)));
    t
}
fn main() {
    let res: usize = std::env::args().nth(1).map(|s| s.parse().unwrap()).unwrap_or(96);
    let gap: f32 = std::env::args().nth(2).map(|s| s.parse().unwrap()).unwrap_or(0.012);
    let narrow = std::env::var("NARROW").is_ok();
    let mut pp = Params::default(); if let Ok(v) = std::env::var("Y") { pp.yield_stress = v.parse().unwrap(); }
    let mut sim = Sim::new(Vec3::new(0.0, -0.05, -0.01), Vec3::new(0.4, 0.1, 0.13), res, pp);
    let floor = vec![[Vec3::new(-1., -1., 0.), Vec3::new(1., -1., 0.), Vec3::new(1., 1., 0.)], [Vec3::new(-1., -1., 0.), Vec3::new(1., 1., 0.), Vec3::new(-1., 1., 0.)]];
    sim.add_collider(&floor, false, ColProps::default());
    let pr = ColProps { narrow, ..Default::default() };
    sim.add_collider(&bx(Vec3::new(0.18, -0.2, gap), Vec3::new(0.2, 0.2, 0.3)), true, pr);
    // empuje: flujo continuo con velocidad hacia la puerta
    sim.add_source(&bx(Vec3::new(0.01, -0.04, 0.001), Vec3::new(0.06, 0.04, 0.05)), Vec3::new(0.6, 0.0, 0.0), 1, 20, true, None, Vec3::ZERO, 0.0, 0.0, 0.0);
    let out = std::env::var("OUT").ok();
    if let Some(o) = &out { std::fs::create_dir_all(o).unwrap(); }
    for f in 1..=72 {
        sim.step_frame(f, 1.0 / 24.0);
        if let Some(o) = &out { if f % 24 == 0 {
            let b: Vec<u8> = sim.positions().iter().flat_map(|x| x.to_le_bytes()).collect();
            std::fs::File::create(format!("{o}/{f:04}.bin")).unwrap().write_all(&b).unwrap();
        }}
    }
    let pos = sim.positions();
    let n = pos.len() / 3;
    let passed = pos.chunks(3).filter(|q| q[0] > 0.2).count();
    let inside = pos.chunks(3).filter(|q| q[0] > 0.18 && q[0] < 0.2 && q[2] > gap + 0.002).count();
    println!("hueco {:.0}mm = {:.1} celdas, abertura_estrecha={narrow}: pasó {passed}/{n} ({:.0}%), dentro de la puerta {inside}",
        gap * 1000.0, gap / sim.dx, 100.0 * passed as f32 / n as f32);
}
