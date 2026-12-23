use glam::Vec3;
use miauyogurt_core::mesh::Tri;
use miauyogurt_core::sim::{Params, Sim};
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
    let res: usize = std::env::args().nth(1).map(|s| s.parse().unwrap()).unwrap_or(96);
    let frames: i32 = std::env::args().nth(2).map(|s| s.parse().unwrap()).unwrap_or(96);
    let mut sim = Sim::new(Vec3::new(-0.02, -0.15, -0.02), Vec3::new(0.42, 0.3, 0.57), res, Params::default().env());
    // pared en x=0 mirando a +X, suelo en z=0 mirando a +Z
    sim.add_collider(&quad(Vec3::new(0., -1., -1.), Vec3::new(0., -1., 1.), Vec3::new(0., 1., 1.), Vec3::new(0., 1., -1.)), false, Default::default());
    sim.add_collider(&quad(Vec3::new(-1., -1., 0.), Vec3::new(1., -1., 0.), Vec3::new(1., 1., 0.), Vec3::new(-1., 1., 0.)), false, Default::default());
    let n = sim.add_source(&bx(Vec3::new(0.0005, -0.05, 0.30), Vec3::new(0.016, 0.05, 0.48)), Vec3::new(0.0, 0.0, 0.0), 1, 1, std::env::var("FILL").is_err(), None, Vec3::ZERO, 0.0, 0.0, 0.0);
    eprintln!("dx={} dims={:?} puntos fuente={}", sim.dx, sim.dims, n);
    std::fs::create_dir_all(std::env::var("OUT").unwrap_or("/tmp/wall".into())).unwrap();
    for f in 1..=frames {
        let t = std::time::Instant::now();
        let s = sim.step_frame(f, 1.0 / 24.0);
        let pos = sim.positions();
        let mut fh = std::fs::File::create(format!("{}/{:04}.bin", std::env::var("OUT").unwrap_or("/tmp/wall".into()), f)).unwrap();
        let b: Vec<u8> = pos.iter().flat_map(|x| x.to_le_bytes()).collect();
        fh.write_all(&b).unwrap();
        let bad = pos.iter().any(|x| !x.is_finite());
        if f == frames { eprintln!("perfil [orden, p2g, rejilla, g2p, colis, emision] = {:.2?} cs={:.2}", sim.prof, sim.sound_speed()); }
        eprintln!("f{f} parts={} substeps={s} {:.0}ms nan={bad}", sim.parts.len(), t.elapsed().as_secs_f64() * 1000.0);
    }
}
