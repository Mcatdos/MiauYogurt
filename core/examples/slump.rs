use glam::Vec3;
use miauyogurt_core::mesh::Tri;
use miauyogurt_core::sim::{Params, Sim};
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
    let ys: f32 = std::env::args().nth(1).unwrap().parse().unwrap();
    let mut pr = Params::default(); pr.yield_stress = ys;
    let mut sim = Sim::new(Vec3::new(-0.1, -0.1, -0.01), Vec3::new(0.2, 0.2, 0.1), 64, pr);
    sim.add_collider(&quad(Vec3::new(-1., -1., 0.), Vec3::new(1., -1., 0.), Vec3::new(1., 1., 0.), Vec3::new(-1., 1., 0.)), false, Default::default());
    sim.add_source(&bx(Vec3::new(-0.02, -0.02, 0.003), Vec3::new(0.02, 0.02, 0.043)), Vec3::ZERO, 1, 1, false, None, Vec3::ZERO, 0.0, 0.0, 0.0);
    for f in 1..=48 { sim.step_frame(f, 1.0/24.0); }
    let p = sim.positions();
    let (mut zmax, mut rmax) = (0f32, 0f32);
    for c in p.chunks(3) { zmax = zmax.max(c[2]); rmax = rmax.max(c[0].abs().max(c[1].abs())); }
    println!("yield {ys}: altura {:.1} mm (era 43), ancho medio {:.1} mm (era 20)", zmax*1000.0, rmax*1000.0);
}
