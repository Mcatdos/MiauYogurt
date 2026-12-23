// Slime: elástico, pegajoso, se estira en hilos y fluye despacio.
//   cargo run --release --example slime -- [res] [cuadros]    CASE=drop | hang    KIND=slime | moco | flubber
use glam::Vec3;
use miauyogurt_core::mesh::Tri;
use miauyogurt_core::sim::{ColProps, Params, Sim};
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

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let res: usize = a.get(1).map(|s| s.parse().unwrap()).unwrap_or(64);
    let frames: i32 = a.get(2).map(|s| s.parse().unwrap()).unwrap_or(96);
    let case = std::env::var("CASE").unwrap_or("drop".into());
    let kind = std::env::var("KIND").unwrap_or("slime".into());
    // los mismos valores que los presets del addon
    let base = Params { bulk_damping: 0.8, ..Params::default() };
    let p = match kind.as_str() {
        "moco" => Params { yield_stress: 1.0, consistency: 40.0, flow_index: 0.7, shear_modulus: 150.0, adhesion: 0.8, stickiness: 0.9, cohesion: 1.0, friction: 0.4, density: 1050.0, relax_time: 0.5, ..base },
        "flubber" => Params { yield_stress: 2.0, consistency: 800.0, flow_index: 1.0, shear_modulus: 3000.0, adhesion: 0.3, stickiness: 0.6, cohesion: 1.0, friction: 0.6, density: 1100.0, relax_time: 5.0, bulk_damping: 0.3, ..base },
        _ => Params { yield_stress: 0.5, consistency: 300.0, flow_index: 0.9, shear_modulus: 600.0, adhesion: 0.7, stickiness: 0.9, cohesion: 1.0, friction: 0.5, density: 1100.0, relax_time: 1.2, ..base },
    }.env();
    let mut sim = Sim::new(Vec3::new(-0.15, -0.1, -0.01), Vec3::new(0.3, 0.2, 0.36), res, p);
    sim.add_collider(&quad(Vec3::new(-1., -1., 0.), Vec3::new(1., -1., 0.), Vec3::new(1., 1., 0.), Vec3::new(-1., 1., 0.)), false, ColProps::default());
    if case == "hang" {
        // una placa a 30 cm con un pegote colgando por debajo
        sim.add_collider(&bx(Vec3::new(-0.08, -0.06, 0.30), Vec3::new(0.08, 0.06, 0.32)), true, ColProps::default());
        sim.add_source(&bx(Vec3::new(-0.03, -0.03, 0.262), Vec3::new(0.03, 0.03, 0.305)), Vec3::ZERO, 1, 1, false, None, Vec3::ZERO, 0.0, 0.0, 0.0);
    } else {
        sim.add_source(&bx(Vec3::new(-0.035, -0.035, 0.15), Vec3::new(0.035, 0.035, 0.22)), Vec3::ZERO, 1, 1, false, None, Vec3::ZERO, 0.0, 0.0, 0.0);
    }
    let out = std::env::var("OUT").unwrap_or(format!("/tmp/slime_{case}_{kind}"));
    std::fs::create_dir_all(&out).unwrap();
    let t0 = std::time::Instant::now();
    let mut line = String::new();
    for f in 1..=frames {
        sim.step_frame(f, 1.0 / 24.0);
        std::fs::File::create(format!("{out}/{f:04}.bin")).unwrap().write_all(&sim.positions().iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>()).unwrap();
        let n = sim.parts.len() as f32;
        let zc = sim.parts.iter().map(|q| q.x.z).sum::<f32>() / n;
        let (zlo, zhi) = sim.parts.iter().fold((f32::MAX, f32::MIN), |(a, b), q| (a.min(q.x.z), b.max(q.x.z)));
        if f % 6 == 0 { line += &format!(" f{f}:{:.0}/{:.0}/{:.0}", zlo * 1e3, zc * 1e3, zhi * 1e3); }
        if sim.parts.iter().any(|q| !q.x.is_finite() || !q.v.is_finite()) { eprintln!("NaN en el cuadro {f}"); break; }
    }
    let up = sim.parts.iter().filter(|q| q.x.z > 0.2).count();
    eprintln!("{case}/{kind}: {} partículas, {:.0} s. z mín/centro/máx (mm):{line}", sim.parts.len(), t0.elapsed().as_secs_f64());
    eprintln!("   quedan arriba (z > 20 cm): {up}   perfil {:.1?}", sim.prof);
}
