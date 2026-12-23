// Barrido de viscosidad como en el video de referencia: varias boquillas vierten
// chorros newtonianos (umbral 0, n = 1) de distinta viscosidad en un mismo dominio.
// Uso: nozzle [res] [cuadros]   VISC="0.01,1,10" (Pa·s por boquilla)  SPEED=0.6  DIAM=0.03
use glam::Vec3;
use miauyogurt_core::mesh::Tri;
use miauyogurt_core::sim::{Params, Sim};
use std::io::Write;

fn quad(a: Vec3, b: Vec3, c: Vec3, d: Vec3) -> Vec<Tri> { vec![[a, b, c], [a, c, d]] }
fn cyl(c: Vec3, r: f32, h: f32, n: usize) -> Vec<Tri> {
    let mut t = vec![];
    let (top, bot) = (c + Vec3::Z * h * 0.5, c - Vec3::Z * h * 0.5);
    for i in 0..n {
        let a0 = std::f32::consts::TAU * i as f32 / n as f32;
        let a1 = std::f32::consts::TAU * (i + 1) as f32 / n as f32;
        let (p0, p1) = (Vec3::new(a0.cos(), a0.sin(), 0.0) * r, Vec3::new(a1.cos(), a1.sin(), 0.0) * r);
        t.push([bot + p0, bot + p1, top + p1]);
        t.push([bot + p0, top + p1, top + p0]);
        t.push([top, top + p0, top + p1]);
        t.push([bot, bot + p1, bot + p0]);
    }
    t
}

fn main() {
    let res: usize = std::env::args().nth(1).map(|s| s.parse().unwrap()).unwrap_or(96);
    let frames: i32 = std::env::args().nth(2).map(|s| s.parse().unwrap()).unwrap_or(96);
    let env = |k: &str, d: f32| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
    let visc: Vec<f32> = std::env::var("VISC").unwrap_or("0.01,1,10".into()).split(',').map(|v| v.parse().unwrap()).collect();
    let (speed, diam, height) = (env("SPEED", 0.6), env("DIAM", 0.03), env("H", 0.42));
    let n = visc.len() as f32;
    let pitch = 0.16;
    let mut p = Params { yield_stress: 0.0, consistency: 1.0, flow_index: 1.0, cohesion: 1.0, relax_time: 0.0, ..Params::default() }.env();
    p.consistency = 1.0;
    let mut sim = Sim::new(Vec3::new(0.0, -0.12, -0.01), Vec3::new(pitch * n, 0.24, height + 0.06), res, p);
    sim.add_collider(&quad(Vec3::new(-1., -1., 0.), Vec3::new(2., -1., 0.), Vec3::new(2., 1., 0.), Vec3::new(-1., 1., 0.)), false, Default::default());
    for (i, &v) in visc.iter().enumerate() {
        let c = Vec3::new(pitch * (i as f32 + 0.5), 0.0, height);
        let id = sim.add_source(&cyl(c, diam * 0.5, 0.02, 24), Vec3::ZERO, 1, frames, true, None, Vec3::NEG_Z, speed, 0.0, 0.0);
        sim.set_source_material(id, v, 1.0);
    }
    let out = std::env::var("OUT").unwrap_or("/tmp/nozzle".into());
    std::fs::create_dir_all(&out).unwrap();
    eprintln!("dx={:.1} mm, chorro de {:.1} celdas", sim.dx * 1e3, diam / sim.dx);
    let t0 = std::time::Instant::now();
    for f in 1..=frames {
        let t = std::time::Instant::now();
        let s = sim.step_frame(f, 1.0 / 24.0);
        let pos = sim.positions();
        let b: Vec<u8> = pos.iter().flat_map(|x| x.to_le_bytes()).collect();
        std::fs::File::create(format!("{out}/{f:04}.bin")).unwrap().write_all(&b).unwrap();
        if f % 4 == 0 {
            let vm = sim.parts.iter().map(|p| p.v.length()).fold(0.0, f32::max); eprintln!("f{f} parts={} substeps={s} {:.0}ms vmax={vm:.1} cs={:.1} perfil={:.1?}", sim.parts.len(), t.elapsed().as_secs_f64() * 1e3, sim.sound_speed(), sim.prof);
        }
    }
    eprintln!("total {:.1}s perfil [orden, p2g, rejilla, g2p, colis, emision] = {:.1?}", t0.elapsed().as_secs_f64(), sim.prof);
}
