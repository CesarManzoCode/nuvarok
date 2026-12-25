//! Invalidación del TLB (I-009, sección 4).
//!
//! - **Local:** `vaciar_local` con INVLPG por página hasta `UMBRAL_PAGINAS`, y
//!   vaciado entero por encima.
//! - **Espacio de usuario:** `LoteTlb::ejecutar_espacios` manda **una sola**
//!   IPI agrupada a las CPU que tienen cargado alguno de los espacios que ven
//!   el cambio; a las que no, les marca las ranuras de PCID como viejas
//!   (invalidación diferida: al volver a cargarlos reciben un PCID limpio).
//!   Qué tiene cargado cada CPU se mira con su candado de PCID, el mismo que
//!   toma para cargar: la que carga el espacio en ese momento o ya lo tenía y
//!   recibe la IPI, o lo carga después, limpio y con las tablas ya cambiadas.
//! - **Núcleo:** `vaciar_nucleo` a todas las CPU; toda hoja de la mitad alta es
//!   GLOBAL, así que INVLPG alcanza; el vaciado entero usa INVPCID tipo 2 o,
//!   sin INVPCID, el cambio de CR4.PGE.
//! - **Lote:** `LoteTlb` junta rangos y marcos; los marcos se liberan solo
//!   después de que todas las CPU confirmaron el vaciado: un marco reusado
//!   mientras otra CPU lo ve por un TLB viejo es una vulnerabilidad.
//!
//! Regla: nunca se espera una IPI con un `Candado` tomado (apaga las
//! interrupciones y otra CPU puede estar girando por él sin atender la IPI).
//! Quien cambia tablas suelta su candado (o usa un candado durmiente) antes de
//! `ejecutar`.
//!
//! Regla: desde que se decide a quién avisar hasta que todas confirman, las
//! interrupciones están apagadas. Si el hilo cambiara de CPU en medio, la que
//! dejó no se vaciaría: se la contó como «esta», y el vaciado local corre en
//! la otra.

use core::sync::atomic::{Ordering, fence};

use comun::arranque::disposicion;

use super::fisica::{self, ListaMarcos, MAX_ORDEN};
use super::{DirFisica, DirVirtual, PAGINA, alinear_abajo, alinear_arriba, cpu_actual, cpu_tiene, cpus_en_marcha, pcid};
use comun::medicion::cuenta;

use crate::medicion::muestreo;
use crate::cpu::percpu::MascaraCpus;
use crate::cpu::registros::{self, cr4, tipo_invpcid};

/// Por encima de estas páginas se vacía todo en vez de página por página.
pub const UMBRAL_PAGINAS: u64 = 32;
/// Rangos que guarda un lote antes de pasar a vaciar todo.
const MAX_RANGOS: usize = 8;
/// Espacios que se vacían con una misma IPI.
const MAX_ESPACIOS: usize = 16;

// ---------------------------------------------------------------------------
// Primitivas locales
// ---------------------------------------------------------------------------

/// Vacía en esta CPU todo el TLB de todos los contextos, globales incluidas.
pub fn vaciar_todo_con_globales_local() {
    crate::medicion::contar(crate::medicion::Contador::VaciadosTlb);
    crate::medicion::traza::registrar(crate::medicion::traza::categoria::TLB, crate::medicion::traza::tipo::VACIADO_TLB, 0, 0);
    if cpu_tiene(|c| c.invpcid) {
        // SEGURIDAD: la CPU tiene INVPCID; invalidar solo obliga a releer tablas.
        unsafe { registros::invpcid(tipo_invpcid::TODO_CON_GLOBALES, 0, 0) };
    } else {
        cambiar_pge();
    }
}

/// Vacía en esta CPU todos los contextos (PCID), sin las entradas globales
/// si se puede (con INVPCID); sin INVPCID se vacía todo.
pub(super) fn vaciar_todos_los_contextos_local() {
    crate::medicion::contar(crate::medicion::Contador::VaciadosTlb);
    crate::medicion::traza::registrar(crate::medicion::traza::categoria::TLB, crate::medicion::traza::tipo::VACIADO_TLB, 0, 0);
    if cpu_tiene(|c| c.invpcid) {
        // SEGURIDAD: como arriba.
        unsafe { registros::invpcid(tipo_invpcid::TODO_SIN_GLOBALES, 0, 0) };
    } else {
        cambiar_pge();
    }
}

/// Cambiar CR4.PGE vacía el TLB entero (todas las PCID, globales incluidas).
fn cambiar_pge() {
    registros::sin_interrupciones(|| {
        let valor = registros::leer_cr4();
        // SEGURIDAD: se invierte PGE y se restaura enseguida; el único efecto
        // es vaciar el TLB. Sin interrupciones para no dejar PGE cambiado.
        unsafe {
            registros::escribir_cr4(valor ^ cr4::PGE);
            registros::escribir_cr4(valor);
        }
    });
}

/// Vacía en esta CPU las entradas no globales del espacio cargado (con PCID,
/// solo las de su PCID).
fn vaciar_espacio_actual_local() {
    // CR3 se lee sin el bit 63: escribirlo así vacía el PCID actual.
    let cr3 = registros::leer_cr3();
    // SEGURIDAD: se recarga la misma tabla y el mismo PCID.
    unsafe { registros::escribir_cr3(cr3) };
    if con_tablas_separadas() {
        crate::cpu::percpu::vaciar_usuario_al_volver();
    }
}

/// Las tablas de usuario y núcleo van separadas (Meltdown). Entonces no hay
/// páginas GLOBAL: cada PCID puede tener su copia de la mitad alta, y el
/// espacio cargado tiene además un PCID de usuario.
fn con_tablas_separadas() -> bool {
    crate::cpu::mitigaciones::plan().aislar
}

fn invalidar_paginas(inicio: u64, fin: u64) {
    if con_tablas_separadas() {
        if fin > disposicion::MITAD_ALTA {
            if pcid::activo() {
                // INVLPG solo alcanza al PCID cargado.
                return vaciar_todo_con_globales_local();
            }
        } else {
            crate::cpu::percpu::vaciar_usuario_al_volver();
        }
    }
    let mut v = inicio;
    while v < fin {
        registros::invlpg(v);
        v += PAGINA;
    }
}

/// Rango alineado a página `[a, b)`; `None` si está vacío o llega al final del espacio.
fn alinear_rango(inicio: u64, fin: u64) -> Option<(u64, u64)> {
    let a = alinear_abajo(inicio, PAGINA);
    let b = alinear_arriba(fin, PAGINA)?;
    (a < b).then_some((a, b))
}

/// Invalida `[inicio, fin)` en esta CPU, en el espacio cargado (o la mitad
/// alta). Más de `UMBRAL_PAGINAS` páginas vacían todo.
pub fn vaciar_local(inicio: DirVirtual, fin: DirVirtual) {
    if inicio.0 >= fin.0 {
        return;
    }
    crate::medicion::contar(crate::medicion::Contador::VaciadosTlb);
    crate::medicion::traza::registrar(
        crate::medicion::traza::categoria::TLB,
        crate::medicion::traza::tipo::VACIADO_TLB,
        inicio.0,
        (fin.0.saturating_sub(inicio.0) / PAGINA).min(u64::from(u32::MAX)) as u32,
    );
    match alinear_rango(inicio.0, fin.0) {
        Some((a, b)) if (b - a) / PAGINA <= UMBRAL_PAGINAS => invalidar_paginas(a, b),
        _ if fin.0 > disposicion::MITAD_ALTA => vaciar_todo_con_globales_local(),
        _ => vaciar_espacio_actual_local(),
    }
}

// ---------------------------------------------------------------------------
// Petición compartida con las IPI
// ---------------------------------------------------------------------------

struct Peticion<'a> {
    rangos: &'a [(u64, u64)],
    todo: bool,
    /// Raíz e identificador de cada espacio; vacío = el núcleo.
    espacios: &'a [(DirFisica, u64)],
}

fn atender(p: &Peticion<'_>) {
    let por_paginas = || {
        for &(a, b) in p.rangos {
            invalidar_paginas(a, b);
        }
    };
    if p.espacios.is_empty() {
        if p.todo {
            vaciar_todo_con_globales_local();
        } else {
            por_paginas();
            // La mitad baja de la maestra no es GLOBAL: si esta CPU no tiene
            // la maestra cargada, sus entradas del PCID 0 quedan viejas.
            if p.rangos.iter().any(|&(a, _)| a < disposicion::MITAD_ALTA) {
                pcid::en_cpu_actual(&[(super::paginas::raiz_nucleo(), pcid::ID_NUCLEO)], || {});
            }
        }
    } else {
        pcid::en_cpu_actual(p.espacios, || {
            if p.todo { vaciar_espacio_actual_local() } else { por_paginas() }
        });
    }
}

fn atender_ipi(dato: usize) {
    // SEGURIDAD: `dato` es la dirección de una `Peticion` en la pila de la CPU
    // que mandó la IPI, que espera (`esperar = true`) a que todas terminen
    // antes de soltarla; solo se lee.
    let peticion = unsafe { &*(dato as *const Peticion<'_>) };
    atender(peticion);
}

/// Atiende `peticion` en esta CPU y en las demás de `destino`, y espera a que
/// todas terminen. Con interrupciones apagadas desde que se eligió `destino`.
fn repartir(peticion: &Peticion<'_>, destino: &MascaraCpus) {
    atender(peticion);
    if !destino.esta_vacia() {
        let desde = muestreo::ahora();
        crate::cpu::ipi::llamar_en(destino, atender_ipi, core::ptr::from_ref(peticion) as usize, true);
        muestreo::contar(cuenta::VACIADO_TLB, desde);
    }
}

// ---------------------------------------------------------------------------
// Lote
// ---------------------------------------------------------------------------

/// Junta rangos a invalidar y marcos a liberar después del vaciado. Se
/// consume con `ejecutar_espacios` o `ejecutar_nucleo`; descartarlo con algo
/// pendiente es un error del núcleo.
pub struct LoteTlb {
    rangos: [(u64, u64); MAX_RANGOS],
    cantidad: usize,
    paginas: u64,
    todo: bool,
    marcos: ListaMarcos,
}

impl LoteTlb {
    pub const fn nuevo() -> LoteTlb {
        LoteTlb { rangos: [(0, 0); MAX_RANGOS], cantidad: 0, paginas: 0, todo: false, marcos: ListaMarcos::nueva() }
    }

    /// Indica si no hay nada pendiente.
    pub fn esta_vacio(&self) -> bool {
        self.cantidad == 0 && !self.todo && self.marcos.esta_vacia()
    }

    /// Agrega `[inicio, fin)` a invalidar.
    pub fn agregar_rango(&mut self, inicio: DirVirtual, fin: DirVirtual) {
        let Some((a, b)) = alinear_rango(inicio.0, fin.0) else {
            if inicio.0 < fin.0 {
                self.todo = true;
            }
            return;
        };
        if self.todo {
            return;
        }
        self.paginas += (b - a) / PAGINA;
        if self.paginas > UMBRAL_PAGINAS {
            self.todo = true;
            return;
        }
        for rango in &mut self.rangos[..self.cantidad] {
            if a <= rango.1 && rango.0 <= b {
                *rango = (rango.0.min(a), rango.1.max(b));
                return;
            }
        }
        if self.cantidad == MAX_RANGOS {
            self.todo = true;
            return;
        }
        self.rangos[self.cantidad] = (a, b);
        self.cantidad += 1;
    }

    /// Libera el bloque `dir` (de orden ≤ `MAX_ORDEN`, el que tiene en sus
    /// metadatos) cuando el vaciado se haya confirmado. El marco no puede
    /// estar en ninguna otra lista.
    pub fn liberar_despues(&mut self, dir: DirFisica, orden: u32) {
        let marco = fisica::marco(dir).unwrap_or_else(|| panic!("memoria: liberación diferida de {dir:?}, que no es RAM"));
        assert!(
            orden <= MAX_ORDEN && marco.orden() as u32 == orden,
            "memoria: liberación diferida de {dir:?} con orden {orden}, reservado con {}",
            marco.orden()
        );
        self.marcos.poner_final(dir.marco());
    }

    fn hay_que_vaciar(&self) -> bool {
        self.todo || self.cantidad > 0
    }

    fn peticion<'a>(&'a self, espacios: &'a [(DirFisica, u64)]) -> Peticion<'a> {
        Peticion { rangos: &self.rangos[..self.cantidad], todo: self.todo, espacios }
    }

    /// Vacía los rangos de todos los `espacios` (raíz e identificador) en las
    /// CPU que los pueden tener en el TLB y después libera los marcos. Van
    /// todos los que ven las tablas cambiadas: el que falte seguiría usando
    /// marcos ya liberados.
    pub fn ejecutar_espacios(mut self, espacios: &mut dyn Iterator<Item = (DirFisica, u64)>) {
        if self.hay_que_vaciar() {
            let mut tanda = [(DirFisica(0), pcid::ID_NUCLEO); MAX_ESPACIOS];
            loop {
                let mut cantidad = 0;
                while cantidad < MAX_ESPACIOS
                    && let Some(espacio) = espacios.next()
                {
                    tanda[cantidad] = espacio;
                    cantidad += 1;
                }
                if cantidad == 0 {
                    break;
                }
                self.vaciar_tanda(&tanda[..cantidad]);
            }
        }
        self.liberar_marcos();
    }

    fn vaciar_tanda(&self, espacios: &[(DirFisica, u64)]) {
        let peticion = self.peticion(espacios);
        registros::sin_interrupciones(|| {
            // Las tablas ya cambiadas deben verse antes de mirar quién tiene
            // los espacios (pareja de la barrera de quien los carga).
            fence(Ordering::SeqCst);
            let yo = cpu_actual();
            let destino = MascaraCpus::vacia();
            for cpu in (0..cpus_en_marcha()).filter(|&c| c != yo) {
                if pcid::marcar_viejos_o_cargado(cpu, espacios) {
                    destino.poner(cpu);
                }
            }
            repartir(&peticion, &destino);
        });
    }

    /// Vacía los rangos de la mitad alta (o la mitad baja de la maestra) en
    /// todas las CPU y después libera los marcos.
    pub fn ejecutar_nucleo(mut self) {
        if self.hay_que_vaciar() {
            let peticion = self.peticion(&[]);
            registros::sin_interrupciones(|| {
                fence(Ordering::SeqCst);
                let yo = cpu_actual();
                let destino = MascaraCpus::vacia();
                for cpu in (0..cpus_en_marcha()).filter(|&c| c != yo) {
                    destino.poner(cpu);
                }
                repartir(&peticion, &destino);
            });
        }
        self.liberar_marcos();
    }

    fn liberar_marcos(&mut self) {
        while let Some(numero) = self.marcos.sacar_frente() {
            let dir = numero.direccion();
            let orden = fisica::marco(dir).map_or(0, |m| m.orden() as u32);
            fisica::liberar(dir, orden);
        }
        self.cantidad = 0;
        self.paginas = 0;
        self.todo = false;
    }
}

impl Default for LoteTlb {
    fn default() -> LoteTlb {
        LoteTlb::nuevo()
    }
}

impl Drop for LoteTlb {
    fn drop(&mut self) {
        assert!(
            self.esta_vacio(),
            "memoria: se descartó un LoteTlb con {} rangos y {} marcos sin vaciar el TLB",
            self.cantidad,
            self.marcos.cuenta()
        );
    }
}

// ---------------------------------------------------------------------------
// Atajo
// ---------------------------------------------------------------------------

/// Invalida `[inicio, fin)` de la mitad alta en todas las CPU.
pub fn vaciar_nucleo(inicio: DirVirtual, fin: DirVirtual) {
    let mut lote = LoteTlb::nuevo();
    lote.agregar_rango(inicio, fin);
    lote.ejecutar_nucleo();
}
