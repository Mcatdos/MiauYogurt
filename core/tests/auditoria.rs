//! Pruebas de las fallas encontradas en la auditoría de la 0.10.0.
use glam::{Mat4, Vec3};
use miauyogurt_core::mesh::Tri;
use miauyogurt_core::sim::{Params, Sim};

fn cube(lo: Vec3, hi: Vec3) -> Vec<Tri> {
    let p = |x: i32, y: i32, z: i32| Vec3::new(if x > 0 { hi.x } else { lo.x }, if y > 0 { hi.y } else { lo.y }, if z > 0 { hi.z } else { lo.z });
    let mut t = vec![];
    for (a, b, c, d) in [
        (p(0, 0, 0), p(0, 1, 0), p(1, 1, 0), p(1, 0, 0)), (p(0, 0, 1), p(1, 0, 1), p(1, 1, 1), p(0, 1, 1)),
        (p(0, 0, 0), p(1, 0, 0), p(1, 0, 1), p(0, 0, 1)), (p(0, 1, 0), p(0, 1, 1), p(1, 1, 1), p(1, 1, 0)),
        (p(0, 0, 0), p(0, 0, 1), p(0, 1, 1), p(0, 1, 0)), (p(1, 0, 0), p(1, 1, 0), p(1, 1, 1), p(1, 0, 1)),
    ] {
        t.push([a, b, c]);
        t.push([a, c, d]);
    }
    t
}

fn still() -> Params {
    Params { gravity: Vec3::ZERO, noise: 0.0, ..Params::water() }
}

/// Un grifo con el objeto escalado debe emitir dentro de su caja, igual que sin escalar.
#[test]
fn grifo_con_escala_emite_dentro() {
    let (lo, hi) = (Vec3::splat(0.4), Vec3::splat(0.6));
    for esc in [1.0f32, 20.0, 0.05] {
        let mut s = Sim::new(Vec3::ZERO, Vec3::ONE, 40, still());
        let m = Mat4::from_translation(Vec3::splat(0.5)) * Mat4::from_scale(Vec3::splat(esc));
        s.add_source(&cube(lo, hi), Vec3::ZERO, 1, 100, true, Some(m), Vec3::ZERO, 0.0, 0.0, 0.0);
        s.step_frame(1, 1.0 / 2400.0);
        let h = s.dx * 0.5;
        let fuera = s.parts.iter().map(|p| (lo - p.x).max(p.x - hi).max_element()).fold(0.0, f32::max);
        println!("escala {esc}: {} partículas, la más lejana {:.2} separaciones fuera", s.parts.len(), fuera / h);
        assert!(s.parts.len() > 3000);
        assert!(fuera < 0.6 * h, "escala {esc}: salen a {:.1} separaciones de la fuente", fuera / h);
    }
}

/// Quieto y ya lleno, el grifo no debe seguir metiendo material.
#[test]
fn grifo_lleno_no_sobrellena() {
    let (lo, hi) = (Vec3::splat(0.4), Vec3::splat(0.6));
    let mut s = Sim::new(Vec3::ZERO, Vec3::ONE, 40, still());
    s.add_source(&cube(lo, hi), Vec3::ZERO, 1, 100, true, Some(Mat4::IDENTITY), Vec3::ZERO, 0.0, 0.0, 0.0);
    s.step_frame(1, 1.0 / 2400.0);
    let n1 = s.parts.len();
    for f in 2..200 {
        s.step_frame(f, 1.0 / 2400.0);
    }
    println!("lleno: {n1} -> {}", s.parts.len());
    assert!((s.parts.len() as f32) < 1.05 * n1 as f32, "{n1} -> {}", s.parts.len());
}

/// Una fuente que se encoge hasta desaparecer no debe amontonar partículas en un punto.
#[test]
fn grifo_que_se_encoge() {
    let c = Vec3::splat(0.5);
    let mut s = Sim::new(Vec3::ZERO, Vec3::ONE, 40, still());
    s.add_source(&cube(Vec3::splat(0.4), Vec3::splat(0.6)), Vec3::ZERO, 1, 100, true, Some(Mat4::from_translation(c)), Vec3::ZERO, 0.0, 0.0, 0.0);
    for f in 1..4 {
        s.set_source_pose(0, f, Mat4::from_translation(c) * Mat4::from_scale(Vec3::splat(if f == 1 { 0.3 } else { 0.0 })));
    }
    s.step_frame(1, 1.0 / 2400.0);
    let h = s.dx * 0.5;
    let caben = (0.2f32 * 0.3 / h).powi(3);
    println!("encogida: {} partículas donde caben {caben:.0}", s.parts.len());
    assert!((s.parts.len() as f32) < 2.0 * caben + 10.0);
    let n = s.parts.len();
    s.step_frame(2, 1.0 / 2400.0);
    s.step_frame(3, 1.0 / 2400.0);
    println!("con escala 0: {n} -> {}", s.parts.len());
    assert!(s.parts.len() <= n + 2);
}

/// Con el solver SPH la red va sin desorden: ningún punto se pierde en las diagonales de las caras.
#[test]
fn sph_llena_el_cubo_entero() {
    let mut s = Sim::new(Vec3::ZERO, Vec3::ONE, 32, still());
    s.backend = 1;
    // 8 celdas de lado = 16 separaciones
    s.add_source(&cube(Vec3::splat(0.25), Vec3::splat(0.5)), Vec3::ZERO, 1, 1, false, Some(Mat4::IDENTITY), Vec3::ZERO, 0.0, 0.0, 0.0);
    println!("SPH: {} de {}", s.sources[0].points.len(), 16 * 16 * 16);
    assert_eq!(s.sources[0].points.len(), 16 * 16 * 16);
}
