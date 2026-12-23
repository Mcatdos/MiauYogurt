// Pruebas de colisión: a qué distancia reposa el material de las caras, qué pasa en los
// bordes y si las paredes delgadas dejan pasar.   cargo run --release --example coltest -- <caso> [res] [cuadros]
// Casos: floor, tilt, edge, edgebox, cup, cupthin, sheet, paddle
use glam::{Mat4, Vec3};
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
/// Vaso abierto por arriba: paredes de grosor `th` (malla cerrada) o láminas sin grosor.
fn cup(c: Vec3, r: f32, h: f32, th: f32) -> Vec<Tri> {
    let mut t = vec![];
    if th > 0.0 {
        t.extend(bx(c + Vec3::new(-r - th, -r - th, -th), c + Vec3::new(r + th, r + th, 0.0)));
        t.extend(bx(c + Vec3::new(-r - th, -r - th, 0.0), c + Vec3::new(-r, r + th, h)));
        t.extend(bx(c + Vec3::new(r, -r - th, 0.0), c + Vec3::new(r + th, r + th, h)));
        t.extend(bx(c + Vec3::new(-r, -r - th, 0.0), c + Vec3::new(r, -r, h)));
        t.extend(bx(c + Vec3::new(-r, r, 0.0), c + Vec3::new(r, r + th, h)));
    } else {
        let p = |x: f32, y: f32, z: f32| c + Vec3::new(x * r, y * r, z * h);
        t.extend(quad(p(-1., -1., 0.), p(1., -1., 0.), p(1., 1., 0.), p(-1., 1., 0.)));
        t.extend(quad(p(-1., -1., 0.), p(-1., -1., 1.), p(1., -1., 1.), p(1., -1., 0.)));
        t.extend(quad(p(1., -1., 0.), p(1., -1., 1.), p(1., 1., 1.), p(1., 1., 0.)));
        t.extend(quad(p(1., 1., 0.), p(1., 1., 1.), p(-1., 1., 1.), p(-1., 1., 0.)));
        t.extend(quad(p(-1., 1., 0.), p(-1., 1., 1.), p(-1., -1., 1.), p(-1., -1., 0.)));
    }
    t
}

fn pct(v: &mut [f32], q: f32) -> f32 {
    if v.is_empty() { return f32::NAN }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[((v.len() - 1) as f32 * q) as usize]
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let case = a.get(1).map(|s| s.as_str()).unwrap_or("floor").to_string();
    let res: usize = a.get(2).map(|s| s.parse().unwrap()).unwrap_or(64);
    let frames: i32 = a.get(3).map(|s| s.parse().unwrap()).unwrap_or(48);
    let water = std::env::var("WATER").is_ok();
    let mut p = Params::default();
    if water {
        p.yield_stress = 0.0; p.consistency = 0.001; p.flow_index = 1.0; p.adhesion = 0.0;
        p.stickiness = 0.0; p.cohesion = 0.0; p.friction = 0.0; p.bulk_damping = 0.2;
    }
    let p = p.env();
    // dominio corrido a propósito para que las caras no caigan sobre los nodos
    let off = Vec3::new(0.0031, 0.0017, 0.0043);
    let mut sim = Sim::new(Vec3::new(-0.2, -0.1, -0.05) + off, Vec3::new(0.4, 0.2, 0.3), res, p);
    let dx = sim.dx;
    let out = std::env::var("OUT").unwrap_or(format!("/tmp/coltest_{case}"));
    std::fs::create_dir_all(&out).unwrap();
    let mut dist: Box<dyn Fn(Vec3) -> f32> = Box::new(|x: Vec3| x.z);
    match case.as_str() {
        "floor" | "floorbox" => {
            if case == "floor" {
                sim.add_collider(&quad(Vec3::new(-1., -1., 0.), Vec3::new(1., -1., 0.), Vec3::new(1., 1., 0.), Vec3::new(-1., 1., 0.)), false, ColProps::default());
            } else {
                sim.add_collider(&bx(Vec3::new(-1., -1., -0.2), Vec3::new(1., 1., 0.)), true, ColProps::default());
            }
            sim.add_source(&bx(Vec3::new(-0.06, -0.04, 0.02), Vec3::new(0.06, 0.04, 0.07)), Vec3::ZERO, 1, 1, false, None, Vec3::ZERO, 0.0, 0.0, 0.0);
        }
        "tilt" => {
            // rampa a 25° que baja hacia +X
            let m = Mat4::from_rotation_y(25f32.to_radians());
            let q: Vec<Tri> = quad(Vec3::new(-1., -1., 0.), Vec3::new(1., -1., 0.), Vec3::new(1., 1., 0.), Vec3::new(-1., 1., 0.))
                .iter().map(|t| [m.transform_point3(t[0]), m.transform_point3(t[1]), m.transform_point3(t[2])]).collect();
            let n = m.transform_vector3(Vec3::Z);
            sim.add_collider(&q, false, ColProps::default());
            sim.add_source(&bx(Vec3::new(-0.16, -0.04, 0.11), Vec3::new(-0.10, 0.04, 0.16)), Vec3::ZERO, 1, 1, false, None, Vec3::ZERO, 0.0, 0.0, 0.0);
            dist = Box::new(move |x: Vec3| x.dot(n));
        }
        "edge" | "edgebox" => {
            // mesa que termina en x = 0, a z = 0.10; el material llega andando hacia +X y cae
            if case == "edge" {
                sim.add_collider(&quad(Vec3::new(-0.3, -1., 0.10), Vec3::new(0.0, -1., 0.10), Vec3::new(0.0, 1., 0.10), Vec3::new(-0.3, 1., 0.10)), false, ColProps::default());
            } else {
                sim.add_collider(&bx(Vec3::new(-0.3, -1., 0.08), Vec3::new(0.0, 1., 0.10)), true, ColProps::default());
            }
            sim.add_collider(&quad(Vec3::new(-1., -1., -0.03), Vec3::new(1., -1., -0.03), Vec3::new(1., 1., -0.03), Vec3::new(-1., 1., -0.03)), false, ColProps::default());
            sim.add_source(&bx(Vec3::new(-0.10, -0.03, 0.11), Vec3::new(-0.03, 0.03, 0.15)), Vec3::new(0.5, 0.0, 0.0), 1, 1, false, None, Vec3::ZERO, 0.0, 0.0, 0.0);
            dist = Box::new(|x: Vec3| if x.x < 0.0 && x.z > 0.09 { x.z - 0.10 } else { f32::NAN });
        }
        "cup" | "cupthin" | "sheet" => {
            // vaso de 8 cm con paredes de 1.5 celdas, de 0.25 celdas o láminas sin grosor
            let th = match case.as_str() { "cup" => 1.5 * dx, "cupthin" => 0.25 * dx, _ => 0.0 };
            let c = Vec3::new(0.0, 0.0, 0.03);
            sim.add_collider(&cup(c, 0.04, 0.12, th), th > 0.0, ColProps::default());
            sim.add_source(&bx(c + Vec3::new(-0.03, -0.03, 0.02), c + Vec3::new(0.03, 0.03, 0.10)), Vec3::ZERO, 1, 1, false, None, Vec3::ZERO, 0.0, 0.0, 0.0);
            dist = Box::new(move |x: Vec3| {
                let q = x - c;
                if q.x.abs() > 0.04 || q.y.abs() > 0.04 || q.z < 0.0 { f32::NAN } else { q.z.min(0.04 - q.x.abs()).min(0.04 - q.y.abs()) }
            });
        }
        "paddle" => {
            // una paleta delgada animada empuja un charco sobre el suelo
            sim.add_collider(&quad(Vec3::new(-1., -1., 0.), Vec3::new(1., -1., 0.), Vec3::new(1., 1., 0.), Vec3::new(-1., 1., 0.)), false, ColProps::default());
            let id = sim.add_rigid_mover(quad(Vec3::new(0., -0.08, 0.002), Vec3::new(0., 0.08, 0.002), Vec3::new(0., 0.08, 0.12), Vec3::new(0., -0.08, 0.12)), true, ColProps::default());
            for f in 0..=frames + 1 {
                let x = -0.15 + 0.2 * ((f as f32 - 12.0) / 24.0).clamp(0.0, 1.0);
                sim.set_mover_matrix(id, f, Mat4::from_translation(Vec3::new(x, 0.0, 0.0)));
            }
            sim.add_source(&bx(Vec3::new(-0.10, -0.04, 0.005), Vec3::new(0.0, 0.04, 0.04)), Vec3::ZERO, 1, 1, false, None, Vec3::ZERO, 0.0, 0.0, 0.0);
        }
        _ => panic!("caso desconocido"),
    }
    let t0 = std::time::Instant::now();
    let mut steps = 0;
    for f in 1..=frames {
        steps += sim.step_frame(f, 1.0 / 24.0);
        let pos = sim.positions();
        let mut fh = std::fs::File::create(format!("{out}/{f:04}.bin")).unwrap();
        fh.write_all(&pos.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>()).unwrap();
    }
    let pos: Vec<Vec3> = sim.positions().chunks(3).map(|q| Vec3::new(q[0], q[1], q[2])).collect();
    let mut d: Vec<f32> = pos.iter().map(|&x| dist(x)).filter(|v| v.is_finite()).collect();
    let n = d.len();
    let lost = pos.len() - n;
    println!("{case} res {res} celda {:.2} mm | {} partículas, {steps} subpasos, {:.1} s  perfil {:.1?}", dx * 1000.0, pos.len(), t0.elapsed().as_secs_f64(), sim.prof);
    println!("  distancia a la cara, en celdas: mín {:+.2}  p1 {:+.2}  p5 {:+.2}  p20 {:+.2}   (ideal: +0.25)",
        pct(&mut d, 0.0) / dx, pct(&mut d, 0.01) / dx, pct(&mut d, 0.05) / dx, pct(&mut d, 0.2) / dx);
    println!("  dentro del objeto (< -0.1 celdas): {}   fuera de la zona medida: {lost} de {}", d.iter().filter(|&&v| v < -0.1 * dx).count(), pos.len());
    match case.as_str() {
        "cup" | "cupthin" | "sheet" => {
            let mut zs: Vec<f32> = pos.iter().map(|x| x.z).collect();
            let top = pct(&mut zs, 0.97);
            println!("  nivel del líquido: {:.1} mm sobre el fondo (ideal {:.1} si queda plano)   escapadas: {lost}", (top - 0.03) * 1000.0, 0.06f32.powi(2) * 0.08 / 0.08f32.powi(2) * 1000.0);
        }
        "edge" | "edgebox" => {
            // material colgado justo debajo del borde, pegado a la arista (no debería quedar nada flotando ahí)
            let hang = pos.iter().filter(|x| x.x > 0.0 && x.x < 3.0 * dx && x.z < 0.10 && x.z > 0.10 - 3.0 * dx).count();
            let under = pos.iter().filter(|x| x.x < -0.5 * dx && x.z < 0.10 - 0.5 * dx && x.z > 0.02).count();
            let fell = pos.iter().filter(|x| x.z < 0.02).count();
            println!("  cayó al suelo: {fell}   colgado junto a la arista: {hang}   metido bajo la mesa: {under}");
        }
        _ => {}
    }
}
