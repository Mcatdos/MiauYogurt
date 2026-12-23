// Disparo: un "paquete" se mueve hacia la pared y lanza un pegote; una "cuchara" pasa por el montón.
use glam::{Mat4, Vec3};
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
    let frames = 48;
    let mut sim = Sim::new(Vec3::new(-0.02, -0.2, -0.02), Vec3::new(0.6, 0.4, 0.5), res, Params::default().env());
    sim.add_collider(&quad(Vec3::new(0., -1., -1.), Vec3::new(0., 1., -1.), Vec3::new(0., 1., 1.), Vec3::new(0., -1., 1.)), false, Default::default());
    sim.add_collider(&quad(Vec3::new(-1., -1., 0.), Vec3::new(1., -1., 0.), Vec3::new(1., 1., 0.), Vec3::new(-1., 1., 0.)), false, Default::default());
    // fuente local: pegote dentro de una caja de 4x4x4 cm, se dispara hacia -X local
    let src_local = bx(Vec3::splat(-0.02), Vec3::splat(0.02));
    let pose = |f: i32| Mat4::from_translation(Vec3::new(0.45 - 0.02 * (f - 1).min(6) as f32, 0.0, 0.3));
    let start_w: Vec<Tri> = src_local.iter().map(|t| [pose(1).transform_point3(t[0]), pose(1).transform_point3(t[1]), pose(1).transform_point3(t[2])]).collect();
    let sid = sim.add_source(&start_w, Vec3::ZERO, 1, 1, false, Some(pose(1)), Vec3::new(-1.0, 0.0, 0.0), 4.0, 8.0f32.to_radians(), 1.0);
    for f in 1..=frames + 1 { sim.set_source_pose(sid, f, pose(f)); }
    // "paquete": caja delgada detrás de la fuente que acompaña el movimiento
    let nomover = std::env::var("NOMOVER").is_ok();
    let pk = sim.add_mover(false, Default::default());
    // "cuchara": placa delgada (malla abierta) que barre por el suelo
    let sp = sim.add_mover(true, Default::default());
    for f in 1..=frames + 1 {
        let o = Vec3::new(0.45 - 0.02 * (f - 1).min(6) as f32 + 0.035, 0.0, 0.3);
        if nomover { continue; }
        sim.set_mover_pose(pk, f, bx(o - Vec3::new(0.01, 0.03, 0.03), o + Vec3::new(0.01, 0.03, 0.03)));
        let y = -0.15 + 0.012 * (f - 1) as f32;
        sim.set_mover_pose(sp, f, quad(Vec3::new(0.0, y, 0.003), Vec3::new(0.12, y, 0.003), Vec3::new(0.12, y, 0.05), Vec3::new(0.0, y, 0.05)));
    }
    std::fs::create_dir_all(std::env::var("OUT").unwrap_or("/tmp/jet".into())).unwrap();
    for f in 1..=frames {
        let t = std::time::Instant::now();
        let s = sim.step_frame(f, 1.0 / 24.0);
        let pos = sim.positions();
        let b: Vec<u8> = pos.iter().flat_map(|x| x.to_le_bytes()).collect();
        std::fs::File::create(format!("{}/{:04}.bin", std::env::var("OUT").unwrap_or("/tmp/jet".into()), f)).unwrap().write_all(&b).unwrap();
        if f % 6 == 0 || f < 3 {
            let bad = pos.iter().any(|x| !x.is_finite());
            let xmin = pos.chunks(3).map(|c| c[0]).fold(f32::INFINITY, f32::min);
            eprintln!("f{f} parts={} substeps={s} {:.0}ms nan={bad} xmin={xmin:.4}", sim.parts.len(), t.elapsed().as_secs_f64() * 1000.0);
        }
    }
}
