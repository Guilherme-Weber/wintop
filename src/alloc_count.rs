//! Alocador contador dos testes: as promessas "sem alocar" dos comentários viram testes.
//!
//! Conta só na thread que chamou `allocations` (os testes rodam em paralelo). Desalocações não
//! contam: o que importa é o custo de cada chamada no caminho quente.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct Counting;

thread_local! {
    static ON: Cell<bool> = const { Cell::new(false) };
    static COUNT: Cell<usize> = const { Cell::new(0) };
}

fn note() {
    // `try_with`: durante a destruição das variáveis da thread o alocador ainda é chamado.
    if ON.try_with(Cell::get).unwrap_or(false) {
        let _ = COUNT.try_with(|c| c.set(c.get() + 1));
    }
}

// SAFETY: repassa tudo ao alocador do sistema sem mudar layout nem ponteiros; `note` não aloca
// (variáveis da thread com inicialização constante e sem destrutor).
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note();
        // SAFETY: mesmo contrato do chamador.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note();
        // SAFETY: mesmo contrato do chamador.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note();
        // SAFETY: mesmo contrato do chamador; `ptr` veio deste alocador, que é o do sistema.
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: mesmo contrato do chamador; `ptr` veio deste alocador, que é o do sistema.
        unsafe { System.dealloc(ptr, layout) }
    }
}

// Under Miri the counter stays off: Miri's own allocator checks every allocation of the code
// under test, while `System` on Windows would run std's aligned-allocation header code, which
// Stacked Borrows flags inside std (not in wintop). `allocations` then counts zero, so the
// "no allocation" tests are not part of the Miri job.
#[cfg_attr(not(miri), global_allocator)]
#[cfg_attr(miri, expect(dead_code, reason = "Miri uses its own allocator"))]
static ALLOC: Counting = Counting;

/// Desliga a contagem mesmo se `f` entrar em pânico.
struct Off;

impl Drop for Off {
    fn drop(&mut self) {
        ON.set(false);
    }
}

/// Executa `f` e devolve o resultado com o número de alocações (e realocações) feitas nesta
/// thread durante a chamada.
pub fn allocations<R>(f: impl FnOnce() -> R) -> (R, usize) {
    COUNT.set(0);
    ON.set(true);
    let off = Off;
    let r = f();
    drop(off);
    (r, COUNT.get())
}

#[cfg(test)]
mod tests {
    use super::allocations;

    #[test]
    fn conta_so_o_que_aloca() {
        let ((), n) = allocations(|| {
            let v = std::hint::black_box(vec![1u8; 64]);
            drop(v);
        });
        assert_eq!(n, 1);
        let (x, n) = allocations(|| std::hint::black_box(2 + 2));
        assert_eq!((x, n), (4, 0));
    }
}
