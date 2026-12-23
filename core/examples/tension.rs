// Tensión superficial: un cubo sin gravedad debe redondearse en esfera.
// Uso: tension [res]   GAMMA=0.5  K=0.05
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
    let res: usize = std::env::args().nth(1).map(|s| s.parse().unwrap()).unwrap_or(48);
    let frames: i32 = std::env::args().nth(2).map(|s| s.parse().unwrap()).unwrap_or(72);
    let p = Params { yield_stress: 0.0, consistency: 0.05, flow_index: 1.0, cohesion: 1.0, relax_time: 0.0,
                     gravity: Vec3::ZERO, surface_tension: 0.5, ..Params::default() }.env();
    let mut sim = Sim::new(Vec3::splat(-0.06), Vec3::splat(0.12), res, p);
    // cubo alargado de 6 x 3 x 3 cm
    sim.add_source(&bx(Vec3::new(-0.03, -0.015, -0.015), Vec3::new(0.03, 0.015, 0.015)), Vec3::ZERO, 1, 1, false, None, Vec3::ZERO, 0.0, 0.0, 0.0);
    let out = std::env::var("OUT").unwrap_or("/tmp/tension".into());
    std::fs::create_dir_all(&out).unwrap();
    for f in 1..=frames {
        let s = sim.step_frame(f, 1.0 / 24.0);
        let pos = sim.positions();
        let b: Vec<u8> = pos.iter().flat_map(|x| x.to_le_bytes()).collect();
        std::fs::File::create(format!("{out}/{f:04}.bin")).unwrap().write_all(&b).unwrap();
        if f % 12 == 0 || f == 1 {
            let n = (pos.len() / 3) as f32;
            let mut c = Vec3::ZERO;
            for q in pos.chunks(3) { c += Vec3::new(q[0], q[1], q[2]) / n; }
            let (mut lo, mut hi) = (Vec3::splat(1e9), Vec3::splat(-1e9));
            for q in pos.chunks(3) { let v = Vec3::new(q[0], q[1], q[2]); lo = lo.min(v); hi = hi.max(v); }
            let e = hi - lo;
            let vm = sim.parts.iter().map(|p| p.v.length()).fold(0.0, f32::max);
            println!("f{f}: extensión {:.1} x {:.1} x {:.1} mm, centro ({:.1},{:.1},{:.1}) mm, vmax {:.3} m/s, {s} subpasos",
                e.x * 1e3, e.y * 1e3, e.z * 1e3, c.x * 1e3, c.y * 1e3, c.z * 1e3, vm);
        }
    }
    // esfera de igual volumen: 6*3*3 cm³ -> diámetro 4.67 cm
    println!("ideal: esfera de 46.7 mm de diámetro");
}
