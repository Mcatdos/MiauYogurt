// Mide el hueco entre el yogurt y una esfera colisionadora (malla cerrada).
use glam::Vec3;
use miauyogurt_core::mesh::Tri;
use miauyogurt_core::sim::{ColProps, Params, Sim};
fn sphere(c: Vec3, r: f32, nu: usize, nv: usize) -> Vec<Tri> {
    let p = |i: usize, j: usize| {
        let th = std::f32::consts::PI * i as f32 / nv as f32;
        let ph = std::f32::consts::TAU * j as f32 / nu as f32;
        c + Vec3::new(th.sin() * ph.cos(), th.sin() * ph.sin(), th.cos()) * r
    };
    let mut t = vec![];
    for i in 0..nv { for j in 0..nu {
        let (a, b, cc, d) = (p(i, j), p(i + 1, j), p(i + 1, j + 1), p(i, j + 1));
        if i > 0 { t.push([a, b, d]); }
        if i < nv - 1 { t.push([b, cc, d]); }
    }}
    t
}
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
    let res: usize = std::env::args().nth(1).map(|s| s.parse().unwrap()).unwrap_or(64);
    let mut sim = Sim::new(Vec3::new(-0.15, -0.15, -0.02), Vec3::new(0.3, 0.3, 0.3), res, Params::default());
    let c = Vec3::new(0.0, 0.0, 0.08); let r = 0.06;
    let mut s = sphere(c, r, 48, 24);
    if std::env::var("FLIP").is_ok() { for t in s.iter_mut() { t.swap(1, 2); } }
    sim.add_collider(&s, true, ColProps::default());
    sim.add_source(&bx(Vec3::new(-0.04, -0.04, 0.15), Vec3::new(0.04, 0.04, 0.2)), Vec3::ZERO, 1, 1, false, None, Vec3::ZERO, 0.0, 0.0, 0.0);
    for f in 1..=36 { sim.step_frame(f, 1.0 / 24.0); }
    let pos = sim.positions();
    let mut gaps: Vec<f32> = pos.chunks(3).map(|q| (Vec3::new(q[0], q[1], q[2]) - c).length() - r).collect();
    let on: Vec<f32> = gaps.iter().copied().filter(|&g| g < 2.0 * sim.dx).collect();
    gaps.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let mut on_s = on.clone(); on_s.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let med = if on_s.is_empty() { f32::NAN } else { on_s[on_s.len() / 10] };
    println!("res {res} celda {:.1}mm espaciado {:.1}mm | hueco min {:.2}mm, p10 capa de contacto {:.2}mm, dentro de la esfera: {}",
        sim.dx * 1000.0, sim.dx * 500.0, gaps[0] * 1000.0, med * 1000.0, gaps.iter().filter(|&&g| g < -0.0005).count());
}
