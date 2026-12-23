//! Caudal de un grifo: volumen emitido contra velocidad × área × tiempo.
use glam::{Mat4, Vec3};
use miauyogurt_core::sim::{Params, Sim};
fn main() {
    let (lo, hi) = (Vec3::new(0.45, 0.45, 0.8), Vec3::new(0.55, 0.55, 0.85));
    let p = |x: i32, y: i32, z: i32| Vec3::new(if x > 0 { hi.x } else { lo.x }, if y > 0 { hi.y } else { lo.y }, if z > 0 { hi.z } else { lo.z });
    let mut t = vec![];
    for (a, b, c, d) in [(p(0,0,0),p(0,1,0),p(1,1,0),p(1,0,0)),(p(0,0,1),p(1,0,1),p(1,1,1),p(0,1,1)),(p(0,0,0),p(1,0,0),p(1,0,1),p(0,0,1)),
        (p(0,1,0),p(0,1,1),p(1,1,1),p(1,1,0)),(p(0,0,0),p(0,0,1),p(0,1,1),p(0,1,0)),(p(1,0,0),p(1,1,0),p(1,1,1),p(1,0,1))] {
        t.push([a, b, c]); t.push([a, c, d]);
    }
    let mut s = Sim::new(Vec3::ZERO, Vec3::ONE, 64, Params::water().env());
    s.add_source(&t, Vec3::new(0.0, 0.0, -1.0), 1, 100, true, Some(Mat4::IDENTITY), Vec3::ZERO, 0.0, 0.0, 0.0);
    let t0 = std::time::Instant::now();
    for f in 1..=16 { s.step_frame(f, 1.0 / 24.0); }
    let v = s.parts.len() as f32 * (s.dx * 0.5).powi(3);
    let want = 0.01 * (0.05 + 16.0 / 24.0);
    println!("caudal: {:.3} del ideal, {} partículas, {:.1} s", v / want, s.parts.len(), t0.elapsed().as_secs_f32());
}
