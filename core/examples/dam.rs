// Rotura de presa en una cubeta: prueba del agua (salpicadura, volumen, espuma).
//   cargo run --release --example dam -- [res] [cuadros]     FLIP=0.9 VOLT=0.05 FOAM=1
use glam::Vec3;
use miauyogurt_core::foam::FoamParams;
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
    let frames: i32 = a.get(2).map(|s| s.parse().unwrap()).unwrap_or(96);
    let p = Params::water().env();
    // cubeta de 60 x 20 x 40 cm; columna de agua de 15 x 20 x 30 cm en un extremo
    let mut sim = Sim::new(Vec3::new(-0.31, -0.11, -0.01), Vec3::new(0.62, 0.22, 0.42), res, p);
    if std::env::var("SALVA").is_ok() {
        sim.backend = 1;
    }
    sim.add_collider(&tank(Vec3::new(-0.30, -0.10, 0.0), Vec3::new(0.30, 0.10, 0.60)), false, ColProps::default());
    sim.add_source(&bx(Vec3::new(-0.295, -0.095, 0.005), Vec3::new(-0.15, 0.095, 0.30)), Vec3::ZERO, 1, 1, false, None, Vec3::ZERO, 0.0, 0.0, 0.0);
    if std::env::var("FOAM").is_ok() {
        sim.set_foam(FoamParams { enabled: true, ..FoamParams::default() });
    }
    let out = std::env::var("OUT").unwrap_or("/tmp/dam".into());
    std::fs::create_dir_all(&out).unwrap();
    // nivel que debe quedar: volumen / área de la cubeta
    let mut ideal = 0.0;
    let t0 = std::time::Instant::now();
    let mut steps = 0;
    for f in 1..=frames {
        steps += sim.step_frame(f, 1.0 / 24.0);
        if f == 1 { ideal = sim.parts.len() as f32 * (sim.dx * 0.5).powi(3) / (0.60 * 0.20); }
        std::fs::File::create(format!("{out}/{f:04}.bin")).unwrap().write_all(&sim.positions().iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>()).unwrap();
        std::fs::File::create(format!("{out}/foam_{f:04}.bin")).unwrap().write_all(&sim.foam.positions().iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>()).unwrap();
        if f % 12 == 0 || f == frames {
            let n = sim.parts.len() as f32;
            let ke = sim.parts.iter().map(|q| q.v.length_squared()).sum::<f32>() / n;
            let zm = sim.parts.iter().map(|q| q.x.z).sum::<f32>() / n;
            let jm = sim.parts.iter().map(|q| q.j).sum::<f32>() / n;
            let bad = sim.parts.iter().any(|q| !q.x.is_finite() || !q.v.is_finite());
            let kinds = sim.foam.parts.iter().fold([0usize; 3], |mut k, q| { k[q.kind as usize] += 1; k });
            eprintln!("f{f} subpasos={steps} v²medio={ke:.4} altura media x2={:.1} mm (ideal {:.1}) J medio={jm:.4} cs={:.1} espuma[rocío,espuma,burbujas]={kinds:?} nan={bad} t={:.0}s",
                zm * 2000.0, ideal * 1000.0, sim.sound_speed(), t0.elapsed().as_secs_f64());
        }
    }
    eprintln!("perfil {:.1?}  memoria {:.0} MB", sim.prof, sim.memory_bytes() as f64 / 1048576.0);
}
