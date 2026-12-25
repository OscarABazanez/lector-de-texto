//! Orden y numeración de las ventanas (sin nada del sistema, para poder probarlo). Cada una se
//! identifica con un número; las pestañas también tienen el suyo.

use std::collections::HashMap;

/// Une las ventanas a la vista con lo que no lo está (minimizadas, otros escritorios, pestañas).
///
/// `visible` llega de adelante hacia atrás, que es el orden de uso. Las demás no tienen posición: se
/// acomodan por `recent` (la más reciente primero), delante de la primera visible que se usó antes
/// que ellas. Las que nunca se han visto al frente van al final.
pub fn merge(visible: &[u64], hidden: &[u64], recent: &[u64]) -> Vec<u64> {
    let rank = |w: u64| recent.iter().position(|&r| r == w);
    let mut known: Vec<u64> = hidden.iter().copied().filter(|&w| rank(w).is_some()).collect();
    known.sort_by_key(|&w| rank(w));
    let mut out = Vec::with_capacity(visible.len() + hidden.len());
    let mut next = known.into_iter().peekable();
    for (i, &v) in visible.iter().enumerate() {
        // La primera es la que se está usando: nada va antes que ella.
        while i > 0 && next.peek().is_some_and(|&h| rank(v).is_none_or(|rv| rank(h).is_some_and(|rh| rh < rv))) {
            out.extend(next.next());
        }
        out.push(v);
    }
    out.extend(next);
    out.extend(hidden.iter().copied().filter(|&w| rank(w).is_none()));
    out
}

/// Pone `w` al principio de las recientes.
pub fn touch(recent: &mut Vec<u64>, w: u64) {
    recent.retain(|&r| r != w);
    recent.insert(0, w);
    recent.truncate(200);
}

/// Número de cada ventana dentro de su app, por antigüedad; 0 si es la única.
pub fn numbers(windows: &[(u64, i32)]) -> HashMap<u64, usize> {
    let mut by_app: HashMap<i32, Vec<u64>> = HashMap::new();
    for &(w, pid) in windows {
        by_app.entry(pid).or_default().push(w);
    }
    let mut out = HashMap::new();
    for mut ws in by_app.into_values() {
        ws.sort_unstable();
        let many = ws.len() > 1;
        out.extend(ws.into_iter().enumerate().map(|(i, w)| (w, if many { i + 1 } else { 0 })));
    }
    out
}

/// `sel` movida `d` lugares en una lista circular de `n`.
pub fn step(sel: usize, d: i32, n: usize) -> usize {
    if n == 0 {
        return 0;
    }
    (sel as i64 + i64::from(d)).rem_euclid(n as i64) as usize
}

/// Las pestañas de fondo que caben: las `max` más recientes y, si faltan, las primeras de la barra.
pub fn recent_tabs(tabs: &[u64], recent: &[u64], max: usize) -> Vec<u64> {
    let mut out = tabs.to_vec();
    // Orden estable: las que nunca se han visto conservan el de la barra.
    out.sort_by_key(|t| recent.iter().position(|r| r == t).unwrap_or(usize::MAX));
    out.truncate(max);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sin_historial_las_ocultas_van_al_final() {
        assert_eq!(merge(&[1, 2, 3], &[8, 9], &[]), [1, 2, 3, 8, 9]);
    }

    #[test]
    fn la_de_otro_escritorio_vuelve_con_un_toque() {
        // Se venía de la 9 (otro escritorio) a la 1: un toque rápido debe regresar a la 9.
        assert_eq!(merge(&[1, 2, 3], &[8, 9], &[1, 9, 2]), [1, 9, 2, 3, 8]);
    }

    #[test]
    fn la_ventana_en_uso_va_primero() {
        assert_eq!(merge(&[1, 2], &[9], &[9, 1, 2]), [1, 9, 2]);
        assert_eq!(merge(&[], &[9, 8], &[8]), [8, 9]);
    }

    #[test]
    fn respeta_el_orden_visible() {
        // El historial dice 3, 2, 1, pero en pantalla el orden real es 1, 2, 3.
        assert_eq!(merge(&[1, 2, 3], &[], &[3, 2, 1]), [1, 2, 3]);
    }

    #[test]
    fn dos_pestanas_se_alternan() {
        // Ventana 1 (navegador) con la pestaña 70 activa; antes se vio la 71 y luego la ventana 2.
        let mut r = vec![1, 70, 71, 2];
        assert_eq!(merge(&[1, 2], &[71], &r), [1, 71, 2]);
        // Se elige la 71: la 70 pasa al fondo y queda a un toque.
        touch(&mut r, 71);
        touch(&mut r, 1);
        assert_eq!(merge(&[1, 2], &[70], &r), [1, 70, 2]);
    }

    #[test]
    fn elige_las_pestanas_recientes() {
        assert_eq!(recent_tabs(&[1, 2, 3, 4], &[9, 4, 2], 3), [4, 2, 1]);
        assert_eq!(recent_tabs(&[1, 2], &[], 0), Vec::<u64>::new());
    }

    #[test]
    fn numera_por_app() {
        let n = numbers(&[(40, 7), (12, 7), (30, 9)]);
        assert_eq!((n[&12], n[&40], n[&30]), (1, 2, 0));
    }

    #[test]
    fn avanza_en_circulo() {
        assert_eq!(step(4, 1, 5), 0);
        assert_eq!(step(0, -1, 5), 4);
        assert_eq!(step(0, -3, 1), 0);
        assert_eq!(step(0, 1, 0), 0);
    }

    #[test]
    fn recientes_sin_repetir() {
        let mut r = vec![1, 2, 3];
        touch(&mut r, 3);
        assert_eq!(r, [3, 1, 2]);
    }
}
