//! Dónde va cada cosa en el panel, en puntos desde la esquina superior izquierda del monitor (sin nada
//! del sistema, para poder probarlo).

/// Alto de las miniaturas al 100 %, en puntos.
pub const THUMB: f64 = 176.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn has(&self, x: f64, y: f64) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

#[derive(Clone, Debug)]
pub struct Layout {
    pub panel: Rect,
    /// Celda de cada ventana: miniatura y títulos, con su margen.
    pub cells: Vec<Rect>,
    /// Alto de las miniaturas.
    pub thumb: f64,
    /// Medidas al tamaño elegido.
    pub size: Size,
}

/// Las medidas del panel para un tamaño `k` (1.0 = 100 %).
#[derive(Clone, Copy, Debug)]
pub struct Size {
    pub k: f64,
    /// Letra de los títulos: no baja de 11 puntos aunque el panel sea chico.
    pub font: f64,
    pub line: f64,
    pub icon: f64,
    /// Margen dentro de la celda.
    pub pad: f64,
    pub note: f64,
}

impl Size {
    pub fn new(k: f64) -> Self {
        let font = (13.0 * k).max(11.0);
        Self { k, font, line: (font * 1.25).ceil(), icon: 28.0 * k, pad: 10.0 * k, note: 0.0 }
    }

    /// Alto de los títulos, con el espacio que los separa de la miniatura.
    pub fn label(&self) -> f64 {
        9.0 * self.k + self.icon.max(self.line * 2.0)
    }
}

/// Las miniaturas del tamaño elegido, o más chicas si así no cabe todo. `ratios`: ancho entre alto de
/// cada ventana. `note`: líneas del aviso de abajo.
pub fn layout(screen: (f64, f64), ratios: &[f64], k: f64, note: usize) -> Layout {
    let mut size = Size::new(k);
    size.note = if note > 0 { note as f64 * size.line + 12.0 * k } else { 0.0 };
    let (margin, gap) = (16.0 * k, 4.0 * k);
    let max_w = screen.0 * 0.92 - margin * 2.0;
    let max_h = screen.1 * 0.86 - margin * 2.0 - size.note;
    let more = size.pad * 2.0 + size.label();

    let mut thumb = THUMB * k;
    let (widths, rows) = loop {
        // Sin extremos que dejen una miniatura inservible.
        let widths: Vec<f64> = ratios
            .iter()
            .map(|r| (r.clamp(0.6, 2.4) * thumb).max(88.0).max(116.0 * k) + size.pad * 2.0)
            .collect();
        let mut rows: Vec<(usize, usize, f64)> = Vec::new();
        for (i, w) in widths.iter().enumerate() {
            match rows.last_mut() {
                Some((_, end, used)) if *used + gap + w <= max_w => {
                    *end = i + 1;
                    *used += gap + w;
                }
                _ => rows.push((i, i + 1, *w)),
            }
        }
        let height = rows.len() as f64 * (thumb + more) + rows.len().saturating_sub(1) as f64 * gap;
        if height <= max_h || thumb <= 44.0 {
            break (widths, rows);
        }
        thumb -= 6.0;
    };

    let inner = rows.iter().map(|r| r.2).fold(0.0, f64::max);
    let height = rows.len() as f64 * (thumb + more) + rows.len().saturating_sub(1) as f64 * gap;
    let (w, h) = (inner + margin * 2.0, height + margin * 2.0 + size.note);
    let panel = Rect { x: ((screen.0 - w) / 2.0).round(), y: ((screen.1 - h) / 2.0).round(), w, h };
    let mut cells = Vec::with_capacity(ratios.len());
    for (n, (from, to, used)) in rows.iter().enumerate() {
        // Cada fila va centrada.
        let mut x = panel.x + margin + (inner - used) / 2.0;
        let y = panel.y + margin + n as f64 * (thumb + more + gap);
        for w in &widths[*from..*to] {
            cells.push(Rect { x, y, w: *w, h: thumb + more });
            x += w + gap;
        }
    }
    Layout { panel, cells, thumb, size }
}

impl Layout {
    /// La miniatura de la celda `i`.
    pub fn thumb_of(&self, i: usize) -> Rect {
        let (c, p) = (self.cells[i], self.size.pad);
        Rect { x: c.x + p, y: c.y + p, w: c.w - p * 2.0, h: self.thumb }
    }

    pub fn hit(&self, x: f64, y: f64) -> Option<usize> {
        self.cells.iter().position(|c| c.has(x, y))
    }

    /// Desde la celda `sel`, la más cercana de la fila de abajo (`d` = 1) o de arriba (-1).
    pub fn row(&self, sel: usize, d: i32) -> usize {
        let Some(from) = self.cells.get(sel) else { return sel };
        let mut tops: Vec<f64> = self.cells.iter().map(|c| c.y).collect();
        tops.dedup();
        let now = tops.iter().position(|&y| y == from.y).unwrap_or(0) as i64;
        let y = tops[(now + i64::from(d)).rem_euclid(tops.len() as i64) as usize];
        let mid = |r: &Rect| r.x + r.w / 2.0;
        let near = |i: &usize| (mid(&self.cells[*i]) - mid(from)).abs();
        (0..self.cells.len())
            .filter(|&i| self.cells[i].y == y)
            .min_by(|a, b| near(a).total_cmp(&near(b)))
            .unwrap_or(sel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: (f64, f64) = (1800.0, 1169.0);

    #[test]
    fn una_fila_centrada() {
        let l = layout(SCREEN, &[1.6, 1.6, 1.0, 1.5], 0.75, 0);
        assert!(l.cells.iter().all(|c| c.y == l.cells[0].y));
        assert_eq!(l.thumb, 132.0);
        let (left, right) = (l.panel.x, SCREEN.0 - l.panel.x - l.panel.w);
        assert!((left - right).abs() <= 1.0);
        let last = l.cells[3];
        assert!((last.x + last.w + 12.0 - (l.panel.x + l.panel.w)).abs() < 0.01);
    }

    #[test]
    fn muchas_ventanas_caben() {
        for n in [1, 9, 24, 40] {
            let l = layout((1440.0, 900.0), &vec![1.6; n], 1.0, 1);
            assert_eq!(l.cells.len(), n);
            assert!(l.panel.y >= 0.0 && l.panel.w <= 1440.0 * 0.93, "{n}: {:?}", l.panel);
        }
    }

    #[test]
    fn raton_y_flechas() {
        let l = layout((1440.0, 900.0), &[1.6; 9], 1.0, 0);
        let c = l.cells[2];
        assert_eq!(l.hit(c.x + 5.0, c.y + 5.0), Some(2));
        assert_eq!(l.hit(0.0, 0.0), None);
        let down = l.row(0, 1);
        assert!(l.cells[down].y > l.cells[0].y);
        assert_eq!(l.cells[l.row(down, -1)].y, l.cells[0].y);
        // Desde la primera fila hacia arriba se llega a la última.
        assert_eq!(l.cells[l.row(0, -1)].y, l.cells[8].y);
        let one = layout(SCREEN, &[1.6, 1.6], 1.0, 0);
        assert_eq!(one.row(1, 1), 1);
    }
}
