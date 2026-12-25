//! Geometría para el posproceso del detector de texto (DB): componentes conexas del mapa de
//! probabilidad, envolvente convexa y rectángulo girado de área mínima. Sin OpenCV.

use serde::{Deserialize, Serialize};

/// Rectángulo girado: centro, lados y ángulo del lado `w` (radianes, sentido horario en pantalla).
/// Se normaliza con `w >= h`: `w` es la dirección del texto.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RotRect {
    pub cx: f32,
    pub cy: f32,
    pub w: f32,
    pub h: f32,
    pub angle: f32,
}

impl RotRect {
    /// Dirección del texto (`u`) y su normal hacia abajo (`v`).
    pub fn axes(&self) -> ((f32, f32), (f32, f32)) {
        let (s, c) = self.angle.sin_cos();
        ((c, s), (-s, c))
    }

    /// Esquinas: arriba-izquierda, arriba-derecha, abajo-derecha, abajo-izquierda (en el
    /// sistema del propio rectángulo).
    pub fn corners(&self) -> [(f32, f32); 4] {
        let ((ux, uy), (vx, vy)) = self.axes();
        let (hw, hh) = (self.w / 2.0, self.h / 2.0);
        let p = |a: f32, b: f32| (self.cx + a * ux + b * vx, self.cy + a * uy + b * vy);
        [p(-hw, -hh), p(hw, -hh), p(hw, hh), p(-hw, hh)]
    }

    /// Coordenadas `(a, b)` de un punto en el sistema del rectángulo (a lo largo y a lo ancho).
    pub fn local(&self, x: f32, y: f32) -> (f32, f32) {
        let ((ux, uy), (vx, vy)) = self.axes();
        let (dx, dy) = (x - self.cx, y - self.cy);
        (dx * ux + dy * uy, dx * vx + dy * vy)
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        let (a, b) = self.local(x, y);
        a.abs() <= self.w / 2.0 && b.abs() <= self.h / 2.0
    }

    /// Lado `w` más largo y ángulo en (-90°, 90°]: el texto se lee de izquierda a derecha.
    fn normalized(mut self) -> Self {
        if self.h > self.w {
            std::mem::swap(&mut self.w, &mut self.h);
            self.angle += std::f32::consts::FRAC_PI_2;
        }
        let pi = std::f32::consts::PI;
        while self.angle > pi / 2.0 {
            self.angle -= pi;
        }
        while self.angle <= -pi / 2.0 {
            self.angle += pi;
        }
        self
    }

    /// El mismo rectángulo crecido `d` por cada lado.
    pub fn grown(&self, d: f32) -> Self {
        Self { w: self.w + 2.0 * d, h: self.h + 2.0 * d, ..*self }
    }
}

/// Envolvente convexa (cadena monótona de Andrew), en sentido antihorario.
pub fn convex_hull(mut pts: Vec<(f32, f32)>) -> Vec<(f32, f32)> {
    pts.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    pts.dedup();
    if pts.len() < 3 {
        return pts;
    }
    let cross = |o: (f32, f32), a: (f32, f32), b: (f32, f32)| (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0);
    let mut hull: Vec<(f32, f32)> = Vec::with_capacity(pts.len() * 2);
    // Mitad inferior.
    for &p in &pts {
        while hull.len() >= 2 && cross(hull[hull.len() - 2], hull[hull.len() - 1], p) <= 0.0 {
            hull.pop();
        }
        hull.push(p);
    }
    // Mitad superior: nunca quita puntos de la inferior.
    let lower = hull.len() + 1;
    for &p in pts.iter().rev().skip(1) {
        while hull.len() >= lower && cross(hull[hull.len() - 2], hull[hull.len() - 1], p) <= 0.0 {
            hull.pop();
        }
        hull.push(p);
    }
    hull.pop();
    hull
}

/// Rectángulo de área mínima que contiene los puntos (calibradores rotatorios sobre la envolvente).
pub fn min_area_rect(points: &[(f32, f32)]) -> Option<RotRect> {
    let hull = convex_hull(points.to_vec());
    match hull.len() {
        0 => return None,
        1 => return Some(RotRect { cx: hull[0].0, cy: hull[0].1, w: 0.0, h: 0.0, angle: 0.0 }),
        _ => {}
    }
    let mut best: Option<(f32, RotRect)> = None;
    for i in 0..hull.len() {
        let (a, b) = (hull[i], hull[(i + 1) % hull.len()]);
        let (ex, ey) = (b.0 - a.0, b.1 - a.1);
        let len = (ex * ex + ey * ey).sqrt();
        if len < 1e-6 {
            continue;
        }
        let (ux, uy) = (ex / len, ey / len);
        let (vx, vy) = (-uy, ux);
        let (mut amin, mut amax, mut bmin, mut bmax) = (f32::MAX, f32::MIN, f32::MAX, f32::MIN);
        for &(x, y) in &hull {
            let pa = x * ux + y * uy;
            let pb = x * vx + y * vy;
            amin = amin.min(pa);
            amax = amax.max(pa);
            bmin = bmin.min(pb);
            bmax = bmax.max(pb);
        }
        let (w, h) = (amax - amin, bmax - bmin);
        let area = w * h;
        if best.as_ref().is_none_or(|(ba, _)| area < *ba) {
            let (ca, cb) = ((amin + amax) / 2.0, (bmin + bmax) / 2.0);
            let rect = RotRect { cx: ca * ux + cb * vx, cy: ca * uy + cb * vy, w, h, angle: uy.atan2(ux) };
            best = Some((area, rect));
        }
    }
    best.map(|(_, r)| r.normalized())
}

/// Píxeles del borde de cada componente 8-conexa de `mask` (1 = texto). El borde basta para la
/// envolvente convexa y reduce mucho los puntos. Devuelve como mucho `max` componentes.
pub fn components(mask: &[u8], w: usize, h: usize, max: usize) -> Vec<Vec<(f32, f32)>> {
    let mut label = vec![0u32; w * h];
    let mut out = Vec::new();
    let mut stack = Vec::new();
    for start in 0..w * h {
        if mask[start] == 0 || label[start] != 0 {
            continue;
        }
        if out.len() >= max {
            break;
        }
        let id = out.len() as u32 + 1;
        let mut border = Vec::new();
        label[start] = id;
        stack.push(start);
        while let Some(i) = stack.pop() {
            let (x, y) = (i % w, i / w);
            let mut edge = x == 0 || y == 0 || x + 1 == w || y + 1 == h;
            for dy in -1i32..=1 {
                for dx in -1i32..=1 {
                    if dx == 0 && dy == 0 {
                        continue;
                    }
                    let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                    if nx < 0 || ny < 0 || nx >= w as i32 || ny >= h as i32 {
                        continue;
                    }
                    let j = ny as usize * w + nx as usize;
                    if mask[j] == 0 {
                        if dx == 0 || dy == 0 {
                            edge = true;
                        }
                    } else if label[j] == 0 {
                        label[j] = id;
                        stack.push(j);
                    }
                }
            }
            if edge {
                border.push((x as f32, y as f32));
            }
        }
        out.push(border);
    }
    out
}

/// Dilatación con un núcleo 2×2 (como `cv2.dilate` con `[[1,1],[1,1]]`): une trazos separados por
/// un píxel.
pub fn dilate2(mask: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut out = vec![0u8; w * h];
    for y in 0..h {
        for x in 0..w {
            let hit = mask[y * w + x] != 0
                || (x > 0 && mask[y * w + x - 1] != 0)
                || (y > 0 && mask[(y - 1) * w + x] != 0)
                || (x > 0 && y > 0 && mask[(y - 1) * w + x - 1] != 0);
            out[y * w + x] = u8::from(hit);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32, tol: f32) -> bool {
        (a - b).abs() <= tol
    }

    #[test]
    fn rectangulo_alineado() {
        let pts = vec![(0.0, 0.0), (10.0, 0.0), (10.0, 4.0), (0.0, 4.0), (5.0, 2.0)];
        let r = min_area_rect(&pts).unwrap();
        assert!(close(r.w, 10.0, 1e-3) && close(r.h, 4.0, 1e-3), "{r:?}");
        assert!(close(r.cx, 5.0, 1e-3) && close(r.cy, 2.0, 1e-3));
        assert!(close(r.angle, 0.0, 1e-3));
    }

    #[test]
    fn rectangulo_girado_como_la_pagina_del_libro() {
        let a = 18.5f32.to_radians();
        let truth = RotRect { cx: 300.0, cy: 200.0, w: 400.0, h: 30.0, angle: a };
        let r = min_area_rect(&truth.corners()).unwrap();
        assert!(close(r.w, 400.0, 0.01) && close(r.h, 30.0, 0.01), "{r:?}");
        assert!(close(r.angle, a, 1e-4), "{r:?}");
        assert!(close(r.cx, 300.0, 0.01) && close(r.cy, 200.0, 0.01));
        // Inclinado al revés (sube hacia la derecha).
        let r = min_area_rect(&RotRect { angle: -a, ..truth }.corners()).unwrap();
        assert!(close(r.angle, -a, 1e-4), "{r:?}");
        assert!(truth.contains(300.0 + 150.0 * a.cos(), 200.0 + 150.0 * a.sin()));
        assert!(!truth.contains(300.0, 260.0));
    }

    #[test]
    fn envolvente_de_una_linea_con_bordes_irregulares() {
        // Borde de una línea de texto horizontal (40×10) con dientes arriba y abajo, como las
        // letras: el rectángulo mínimo debe quedar horizontal y cubrir todo.
        let mut pts = Vec::new();
        for x in 0..40 {
            let top = if x % 3 == 0 { 0.0 } else { 2.0 };
            let bottom = if x % 4 == 0 { 10.0 } else { 8.0 };
            pts.push((x as f32, top));
            pts.push((x as f32, bottom));
        }
        let hull = convex_hull(pts.clone());
        for &(x, y) in &pts {
            let inside = hull.iter().zip(hull.iter().cycle().skip(1)).all(|(a, b)| {
                (b.0 - a.0) * (y - a.1) - (b.1 - a.1) * (x - a.0) >= -1e-3
            });
            assert!(inside, "({x}, {y}) quedó fuera de la envolvente {hull:?}");
        }
        let r = min_area_rect(&pts).unwrap();
        assert!(close(r.angle, 0.0, 1e-3), "{r:?}");
        assert!(close(r.w, 39.0, 1e-3) && close(r.h, 10.0, 1e-3), "{r:?}");
    }

    #[test]
    fn componentes_y_dilatacion() {
        // Dos manchas separadas por una columna vacía: dos componentes; dilatadas, una sola.
        let (w, h) = (7, 3);
        let mut m = vec![0u8; w * h];
        for y in 0..3 {
            for x in [0, 1, 2, 4, 5, 6] {
                m[y * w + x] = 1;
            }
        }
        assert_eq!(components(&m, w, h, 100).len(), 2);
        assert_eq!(components(&dilate2(&m, w, h), w, h, 100).len(), 1);
        assert_eq!(components(&m, w, h, 1).len(), 1);
    }
}
