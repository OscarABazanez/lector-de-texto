//! Los bloques grandes de memoria (capturas, imágenes, audio) se piden y se devuelven directo al sistema.
//!
//! El asignador de macOS se guarda los que se sueltan para reusarlos, y no los entrega ni pidiéndoselo
//! (`malloc_zone_pressure_relief`): tras una sola captura Lector se quedaba con decenas de MB ocupados.

use std::alloc::{GlobalAlloc, Layout, System};
use std::ffi::c_void;

/// Desde este tamaño. Son pocos y duran poco: el costo de pedirlos al sistema no se nota.
const BIG: usize = 1 << 20;
/// El tamaño de página más chico de las Mac (Intel); los bloques salen alineados al menos a esto.
const PAGE: usize = 4096;

const PROT_READ_WRITE: i32 = 1 | 2;
const MAP_PRIVATE_ANON: i32 = 0x0002 | 0x1000;

extern "C" {
    fn mmap(addr: *mut c_void, len: usize, prot: i32, flags: i32, fd: i32, offset: i64) -> *mut c_void;
    fn munmap(addr: *mut c_void, len: usize) -> i32;
}

pub struct BigToSystem;

/// Depende sólo de `layout`, que es el mismo al pedir y al soltar: así cada bloque vuelve a donde salió.
fn is_big(l: &Layout) -> bool {
    l.size() >= BIG && l.align() <= PAGE
}

// SAFETY: los bloques chicos son de `System`, que cumple el contrato. Los grandes son páginas propias,
// en cero y alineadas a `PAGE`, que se devuelven con el mismo tamaño con que se pidieron. `realloc` es el
// de fábrica (pedir, copiar, soltar), que usa estas mismas funciones, salvo entre bloques chicos.
unsafe impl GlobalAlloc for BigToSystem {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if !is_big(&l) {
            return System.alloc(l);
        }
        let p = mmap(std::ptr::null_mut(), l.size(), PROT_READ_WRITE, MAP_PRIVATE_ANON, -1, 0);
        // MAP_FAILED es -1.
        if p as isize == -1 {
            std::ptr::null_mut()
        } else {
            p.cast()
        }
    }

    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        // Las páginas nuevas ya vienen en cero.
        if is_big(&l) { self.alloc(l) } else { System.alloc_zeroed(l) }
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        if is_big(&l) {
            munmap(p.cast(), l.size());
        } else {
            System.dealloc(p, l);
        }
    }

    unsafe fn realloc(&self, p: *mut u8, l: Layout, size: usize) -> *mut u8 {
        let new = Layout::from_size_align_unchecked(size, l.align());
        if !is_big(&l) && !is_big(&new) {
            return System.realloc(p, l, size);
        }
        let q = self.alloc(new);
        if !q.is_null() {
            std::ptr::copy_nonoverlapping(p, q, l.size().min(size));
            self.dealloc(p, l);
        }
        q
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crece_y_encoge_cruzando_el_limite() {
        // El asignador global de las pruebas es éste mismo.
        let mut v: Vec<u8> = Vec::new();
        for i in 0..3 * BIG {
            v.push((i % 251) as u8);
        }
        assert!(v.iter().enumerate().all(|(i, b)| *b == (i % 251) as u8));
        v.truncate(BIG / 2);
        v.shrink_to_fit();
        assert!(v.iter().enumerate().all(|(i, b)| *b == (i % 251) as u8));
        v.resize(2 * BIG, 7);
        assert!(v[BIG / 2..].iter().all(|b| *b == 7) && v[300] == (300 % 251) as u8);
    }

    #[test]
    fn en_cero_y_justo_en_el_limite() {
        for n in [BIG - 1, BIG, BIG + 1, 5 * BIG + 123] {
            let v = vec![0u8; n];
            assert!(v.iter().all(|b| *b == 0));
            let w: Vec<u64> = vec![0; n / 8 + 1];
            assert_eq!(w.as_ptr() as usize % 8, 0);
            assert!(w.iter().all(|b| *b == 0));
        }
    }

    #[test]
    fn desde_varios_hilos() {
        std::thread::scope(|s| {
            for t in 0..8u8 {
                s.spawn(move || {
                    for k in 0..20usize {
                        let v = vec![t; BIG / 2 + k * 100_003];
                        assert!(v.iter().all(|b| *b == t));
                    }
                });
            }
        });
    }
}
