//! Tablas raíz, de contexto y de PASID: qué traducción usa cada aparato
//! (especificación, 9.1 a 9.6).
//!
//! La raíz tiene una entrada por bus y cada tabla de contexto una por función.
//! Lo que no está presente se bloquea y se informa: así empieza todo. En modo
//! escalable, el contexto apunta a un directorio y una tabla de PASID propios
//! de la función; los aparatos no usan PASID, y sus pedidos se traducen por la
//! entrada 0.
//!
//! Un contexto cambia de una vez (16 bytes atómicos), sin pasar por «no
//! presente»: un aparato que el firmware sigue usando no ve un hueco. En modo
//! escalable se arma una tabla de PASID nueva y se cambia el puntero.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ptr::{read_volatile, write_volatile};

use comun::llamadas::Error;

use super::super::pagina_en_cero;
use super::cola::Orden;
use super::registros::{self as r, cap, ecap, mando};
use super::tablas::{ConAts, Dominio};
use super::unidad::Unidad;
use crate::memoria::{DirFisica, PAGINA, fisica, fisica_a_virtual};

const PRESENTE: u64 = 1 << 0;
const DIRECCION: u64 = 0x000F_FFFF_FFFF_F000;
/// Contexto heredado: con TLB de aparato, y de paso.
const TIPO_CON_TLB: u64 = 0b01 << 2;
const TIPO_PASO: u64 = 0b10 << 2;
/// Contexto escalable: con TLB de aparato.
const TLB_APARATO: u64 = 1 << 2;
/// Entrada de PASID: tipo de traducción (bits 8:6).
const PASID_PRIMER_NIVEL: u64 = 0b001 << 6;
const PASID_SEGUNDO_NIVEL: u64 = 0b010 << 6;
const PASID_PASO: u64 = 0b100 << 6;
/// Bits 87 y 88 de la entrada de PASID (en su segundo entero).
const PASID_TABLAS_COHERENTES: u64 = 1 << 23;
const PASID_FORZAR_COHERENCIA: u64 = 1 << 24;
/// Número de dominio de lo que pasa sin traducir.
const DOMINIO_PASO: u16 = 1;

/// Escribe 16 bytes de una vez: la unidad lee la entrada entera o vieja o
/// nueva, nunca mezclada.
///
/// # Safety
/// `p` apunta a 16 bytes propios del que llama, alineados a 16 y mapeados.
pub(super) unsafe fn escribir_128(p: *mut u64, bajo: u64, alto: u64) {
    // SEGURIDAD: `cmpxchg16b` escribe solo los 16 bytes de `p` (lo garantiza el
    // que llama) y toda CPU con VT-d lo tiene. LLVM no deja usar rbx como
    // operando: se guarda en rsi y se devuelve (con registros fijos, para que
    // ningún otro operando caiga en rbx). Si la comparación falla, rdx:rax
    // quedan con lo que hay y se repite.
    unsafe {
        core::arch::asm!(
            "xchg rsi, rbx",
            "2: lock cmpxchg16b [rdi]",
            "jnz 2b",
            "mov rbx, rsi",
            in("rdi") p,
            inout("rsi") bajo => _,
            in("rcx") alto,
            inout("rax") 0u64 => _,
            inout("rdx") 0u64 => _,
            options(nostack)
        );
    }
}

/// Cómo se traduce lo que pide un identificador.
#[derive(Clone, Copy)]
pub enum Destino<'a> {
    Bloqueado,
    /// Sin traducir ni comprobar.
    Paso,
    Dominio(&'a Dominio),
}

/// Lo que le toca a un identificador cuando nadie lo tiene entregado. El que
/// no figura queda bloqueado.
#[derive(Clone)]
pub enum Reposo {
    Paso,
    /// Dominio con la memoria del firmware mapeada uno a uno.
    Firmware(Arc<Dominio>),
}

pub struct Contextos {
    raiz: DirFisica,
    reposo: Vec<(u16, Reposo)>,
    /// Directorio de PASID de cada identificador (modo escalable).
    directorios: Vec<(u16, DirFisica)>,
    /// Aparatos con ATS encendido y el dominio que usan.
    pub(super) ats: Vec<(ConAts, Arc<Dominio>)>,
}

impl Contextos {
    pub fn nuevos() -> Result<Contextos, Error> {
        Ok(Contextos { raiz: pagina_en_cero(0)?, reposo: Vec::new(), directorios: Vec::new(), ats: Vec::new() })
    }
}

fn leer(p: *mut u64) -> u64 {
    // SEGURIDAD: `p` es una entrada, alineada a 8, de una tabla propia de la
    // unidad en el mapa directo.
    unsafe { read_volatile(p) }
}

/// Suelta un directorio de PASID y su tabla.
fn liberar_directorio(directorio: DirFisica) {
    let tabla = leer(fisica_a_virtual(directorio) as *mut u64) & DIRECCION;
    if tabla != 0 {
        fisica::liberar_pagina(DirFisica(tabla));
    }
    fisica::liberar_pagina(directorio);
}

impl Unidad {
    /// Escribe una entrada de 8 bytes de una tabla y la lleva a memoria.
    fn escribir_en_tabla(&self, tabla: DirFisica, indice: u64, valor: u64) {
        let p = (fisica_a_virtual(tabla) as u64 + 8 * (indice & 0x1FF)) as *mut u64;
        // SEGURIDAD: la entrada está dentro de una página propia de la unidad,
        // en el mapa directo y alineada a 8.
        unsafe { write_volatile(p, valor) };
        self.sincronizar(p as u64, 8);
    }

    /// Entrada de contexto de `id`. Si falta su tabla, la crea con `crear`
    /// (el segundo valor lo dice) o devuelve `None`.
    fn entrada(&self, c: &Contextos, id: u16, crear: bool) -> Result<Option<(*mut u64, bool)>, Error> {
        let (bus, funcion) = (u64::from(id >> 8), u64::from(id & 0xFF));
        // Escalable: una tabla para los aparatos 0 a 15 y otra para los demás,
        // con entradas de 32 bytes.
        let (mitad, lugar) = if self.escalable() { (funcion >> 7, (funcion & 0x7F) * 32) } else { (0, funcion * 16) };
        let e = leer((fisica_a_virtual(c.raiz) as u64 + bus * 16 + mitad * 8) as *mut u64);
        let (tabla, nueva) = if e & PRESENTE != 0 {
            (DirFisica(e & DIRECCION), false)
        } else if crear {
            let t = pagina_en_cero(0)?;
            self.sincronizar(fisica_a_virtual(t) as u64, PAGINA);
            self.escribir_en_tabla(c.raiz, bus * 2 + mitad, t.0 | PRESENTE);
            (t, true)
        } else {
            return Ok(None);
        };
        Ok(Some(((fisica_a_virtual(tabla) as u64 + lugar) as *mut u64, nueva)))
    }

    /// Mayor ancho de tablas admitido, que es el que pide el modo de paso.
    fn ancho_mayor(&self) -> u64 {
        let sagaw = (self.cap >> 8) & 0b1110;
        u64::from(u64::BITS - 1 - (sagaw | 0b10).leading_zeros())
    }

    /// Directorio y tabla de PASID con la entrada 0 hacia `destino`.
    fn armar_pasid(&self, destino: Destino) -> Result<DirFisica, Error> {
        let tabla = pagina_en_cero(0)?;
        let directorio = match pagina_en_cero(0) {
            Ok(d) => d,
            Err(e) => {
                fisica::liberar_pagina(tabla);
                return Err(e);
            }
        };
        let mut coherencia = 0;
        if self.tiene(ecap::TABLAS_COHERENTES) {
            coherencia |= PASID_TABLAS_COHERENTES;
        }
        if self.tiene(ecap::FORZAR_COHERENCIA) {
            coherencia |= PASID_FORZAR_COHERENCIA;
        }
        let w = match destino {
            Destino::Bloqueado => [0; 3],
            Destino::Paso => [PRESENTE | PASID_PASO | self.ancho_mayor() << 2, coherencia | u64::from(DOMINIO_PASO), 0],
            Destino::Dominio(d) if d.primer_nivel() => {
                [PRESENTE | PASID_PRIMER_NIVEL, coherencia | u64::from(d.numero), d.raiz.0]
            }
            Destino::Dominio(d) => [
                PRESENTE | PASID_SEGUNDO_NIVEL | u64::from(self.niveles - 2) << 2 | d.raiz.0,
                coherencia | u64::from(d.numero),
                0,
            ],
        };
        for (i, valor) in w.into_iter().enumerate() {
            self.escribir_en_tabla(tabla, i as u64, valor);
        }
        self.sincronizar(fisica_a_virtual(tabla) as u64, PAGINA);
        self.sincronizar(fisica_a_virtual(directorio) as u64, PAGINA);
        self.escribir_en_tabla(directorio, 0, tabla.0 | PRESENTE);
        Ok(directorio)
    }

    /// Dirige lo que pide `id` a `destino` e invalida lo guardado de antes.
    /// `con_tlb`: el aparato puede pedir traducciones (ATS). `tlb`: el aparato
    /// venía con ATS y hay que vaciar su TLB.
    pub(super) fn dirigir(
        &self,
        c: &mut Contextos,
        id: u16,
        destino: Destino,
        con_tlb: bool,
        tlb: Option<ConAts>,
    ) -> Result<(), Error> {
        if let Destino::Dominio(d) = destino
            && !core::ptr::eq(d.unidad, self)
        {
            crate::error!("iommu: el dominio {} es de la unidad {} y {:#06x} está en la {}", d.numero, d.unidad.indice + 1, id, self.indice + 1);
            return Err(Error::ArgumentoInvalido);
        }
        let bloquear = matches!(destino, Destino::Bloqueado);
        let Some((p, tabla_nueva)) = self.entrada(c, id, !bloquear)? else {
            return Ok(());
        };
        c.directorios.try_reserve(1).map_err(|_| Error::SinMemoria)?;
        let posicion = c.directorios.iter().position(|(i, _)| *i == id);
        let directorio_viejo = posicion.map(|i| c.directorios[i].1);
        let (viejo_bajo, viejo_alto) = (leer(p), leer(p.wrapping_add(1)));
        let estaba = viejo_bajo & PRESENTE != 0;
        let dominio_viejo = match directorio_viejo {
            _ if !estaba => 0,
            Some(d) => {
                let tabla = leer(fisica_a_virtual(d) as *mut u64) & DIRECCION;
                leer((fisica_a_virtual(DirFisica(tabla)) as u64 + 8) as *mut u64) as u16
            }
            None => (viejo_alto >> 8) as u16,
        };

        let mut directorio = None;
        let (bajo, alto) = match destino {
            Destino::Bloqueado => (0, 0),
            _ if self.escalable() => {
                let d = self.armar_pasid(destino)?;
                directorio = Some(d);
                // PDTS 0 (128 entradas de directorio) y PASID 0 para lo que no lleva.
                (PRESENTE | d.0 | if con_tlb { TLB_APARATO } else { 0 }, 0)
            }
            Destino::Paso => (PRESENTE | TIPO_PASO, self.ancho_mayor() | u64::from(DOMINIO_PASO) << 8),
            Destino::Dominio(d) => (
                PRESENTE | d.raiz.0 | if con_tlb { TIPO_CON_TLB } else { 0 },
                u64::from(self.niveles - 2) | u64::from(d.numero) << 8,
            ),
        };
        // SEGURIDAD: `p` es la entrada de `id` en una tabla propia de la unidad,
        // alineada a 16; el candado de los contextos la protege de otras CPU.
        unsafe { escribir_128(p, bajo, alto) };
        self.sincronizar(p as u64, 16);
        match (posicion, directorio) {
            (Some(i), Some(d)) => c.directorios[i].1 = d,
            (Some(i), None) => {
                c.directorios.swap_remove(i);
            }
            (None, Some(d)) => c.directorios.push((id, d)),
            (None, None) => {}
        }

        let modo_cache = self.cap & cap::MODO_CACHE != 0;
        let invalidado = if tabla_nueva && modo_cache {
            self.invalidar_todo()
        } else if estaba || modo_cache {
            let contexto = Orden::ContextoAparato { dominio: dominio_viejo, id };
            let iotlb = Orden::IotlbDominio { dominio: dominio_viejo };
            let propias = if self.escalable() {
                self.invalidar(&[contexto, Orden::PasidDominio { dominio: dominio_viejo }, iotlb])
            } else {
                self.invalidar(&[contexto, iotlb])
            };
            let aparato = tlb.map_or(Ok(()), |a| self.invalidar(&[Orden::TlbAparato { id, pendientes: a.pendientes }]));
            propias.and(aparato)
        } else {
            self.publicar_cambios()
        };
        // Sin confirmación la unidad puede seguir leyendo las tablas viejas:
        // no se reutilizan.
        if invalidado.is_ok()
            && let Some(d) = directorio_viejo
        {
            liberar_directorio(d);
        }
        invalidado
    }

    /// Olvida todo lo de DMA que la unidad pudo guardar.
    pub(super) fn invalidar_todo(&self) -> Result<(), Error> {
        if self.escalable() {
            self.invalidar(&[Orden::ContextoTodo, Orden::PasidTodo, Orden::IotlbTodo])
        } else {
            self.invalidar(&[Orden::ContextoTodo, Orden::IotlbTodo])
        }
    }

    /// Da la tabla raíz a la unidad y olvida lo del firmware.
    pub(super) fn poner_raiz(&self) -> Result<(), Error> {
        let raiz = self.contextos.lock().raiz;
        self.sincronizar(fisica_a_virtual(raiz) as u64, PAGINA);
        self.escribir64(r::RAIZ, raiz.0 | if self.escalable() { r::RAIZ_ESCALABLE } else { 0 });
        self.mandar(mando::PONER_RAIZ, true, "poner la tabla raíz")?;
        self.invalidar_todo()
    }

    /// Fija el reposo de `id` (`None`: bloqueado) y se lo aplica.
    pub(super) fn fijar_reposo(&self, id: u16, reposo: Option<Reposo>) -> Result<(), Error> {
        let mut c = self.contextos.lock();
        c.reposo.try_reserve(1).map_err(|_| Error::SinMemoria)?;
        // Lo de antes se suelta al final, cuando ya no lo nombra nadie.
        let anterior = c.reposo.iter().position(|(i, _)| *i == id).map(|p| c.reposo.swap_remove(p));
        if let Some(r) = &reposo {
            c.reposo.push((id, r.clone()));
        }
        let resultado = self.dirigir(&mut c, id, destino_de(reposo.as_ref()), false, None);
        drop(c);
        drop(anterior);
        resultado
    }

    pub(super) fn reposo_de(&self, c: &Contextos, id: u16) -> Option<Reposo> {
        c.reposo.iter().find(|(i, _)| *i == id).map(|(_, r)| r.clone())
    }
}

pub(super) fn destino_de(reposo: Option<&Reposo>) -> Destino<'_> {
    match reposo {
        None => Destino::Bloqueado,
        Some(Reposo::Paso) => Destino::Paso,
        Some(Reposo::Firmware(d)) => Destino::Dominio(d),
    }
}
