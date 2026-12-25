//! Una unidad IOMMU de AMD: registros, búfer de comandos y registro de eventos.
//!
//! Los comandos se escriben en un anillo de 256 entradas de 16 bytes; la
//! espera de terminación (`COMPLETION_WAIT`) escribe un número de secuencia en
//! una página del núcleo y se espera ese número dando vueltas, con un plazo:
//! se puede usar con las interrupciones apagadas y desde una interrupción.

use core::ptr::{read_volatile, write_volatile};

use comun::llamadas::{Cache, Error};

use super::ivrs::{Ivhd, bandera_ivhd};
use super::pagina_en_cero;
use crate::memoria::{DirFisica, PAGINA, fisica_a_virtual, zona_nucleo};
use crate::reloj::Temporizador;
use crate::sinc::Candado;

/// Registros (desplazamientos en la ventana MMIO).
pub mod registro {
    pub const TABLA_APARATOS: u64 = 0x00;
    pub const COMANDOS: u64 = 0x08;
    pub const EVENTOS: u64 = 0x10;
    pub const CONTROL: u64 = 0x18;
    pub const EXCLUSION_BASE: u64 = 0x20;
    pub const EXCLUSION_LIMITE: u64 = 0x28;
    pub const EFR: u64 = 0x30;
    pub const COMANDOS_CABEZA: u64 = 0x2000;
    pub const COMANDOS_COLA: u64 = 0x2008;
    pub const EVENTOS_CABEZA: u64 = 0x2010;
    pub const EVENTOS_COLA: u64 = 0x2018;
    pub const ESTADO: u64 = 0x2020;
}

/// Bits del registro de control.
pub mod control {
    pub const IOMMU: u64 = 1 << 0;
    pub const HT_TUNEL: u64 = 1 << 1;
    pub const EVENTOS: u64 = 1 << 2;
    pub const INTERRUPCION_EVENTOS: u64 = 1 << 3;
    pub const PASS_PW: u64 = 1 << 8;
    pub const RES_PASS_PW: u64 = 1 << 9;
    pub const COHERENTE: u64 = 1 << 10;
    pub const ISOC: u64 = 1 << 11;
    pub const COMANDOS: u64 = 1 << 12;
}

/// Bits del registro de estado.
pub mod estado {
    pub const DESBORDE_EVENTOS: u64 = 1 << 0;
    pub const INTERRUPCION_EVENTOS: u64 = 1 << 1;
    pub const INTERRUPCION_ESPERA: u64 = 1 << 2;
    pub const EVENTOS_CORRIENDO: u64 = 1 << 3;
    pub const COMANDOS_CORRIENDO: u64 = 1 << 4;
}

/// Bit del EFR: admite `INVALIDATE_IOMMU_ALL`.
pub const EFR_INVALIDAR_TODO: u64 = 1 << 6;

/// Bytes de la ventana de registros que se mapean.
pub(super) const VENTANA: u64 = 0x4000;
/// Entradas de los anillos (2^8 = 256 de 16 bytes: una página).
const LARGO_ANILLO_CODIGO: u64 = 8;
const ENTRADAS_ANILLO: u64 = 1 << LARGO_ANILLO_CODIGO;
/// Plazo de una espera de terminación.
const PLAZO_ESPERA_NS: i64 = 200_000_000;
/// Plazo para que la unidad se detenga al apagarla.
const PLAZO_APAGADO_NS: i64 = 50_000_000;

/// Códigos de comando.
mod codigo {
    pub const ESPERAR_TERMINACION: u32 = 0x1;
    pub const INVALIDAR_APARATO: u32 = 0x2;
    pub const INVALIDAR_PAGINAS: u32 = 0x3;
    pub const INVALIDAR_INTERRUPCIONES: u32 = 0x5;
    pub const INVALIDAR_TODO: u32 = 0x8;
}

/// Estado del anillo de comandos.
struct Comandos {
    /// Dirección virtual (mapa directo) del anillo.
    anillo: u64,
    /// Índice de la próxima entrada a escribir.
    cola: u64,
    /// Dirección física y virtual del semáforo de las esperas.
    semaforo_fisico: u64,
    semaforo: u64,
    secuencia: u64,
}

/// Estado del registro de eventos.
pub(super) struct Eventos {
    pub anillo: u64,
    pub fisica: DirFisica,
}

pub struct Unidad {
    /// Índice entre las unidades (`InfoAparato::iommu` = índice + 1).
    pub indice: usize,
    pub segmento: u16,
    /// DeviceID de su función PCI.
    pub id_aparato: u16,
    pub capacidad: u16,
    pub efr: u64,
    pub banderas: u8,
    base: u64,
    /// Dirección física de sus registros.
    pub(super) fisica_registros: u64,
    comandos: Candado<Comandos>,
    pub(super) eventos: Candado<Eventos>,
    pub(super) fisica_comandos: DirFisica,
    /// Revisión periódica del registro de eventos si no hay interrupción.
    pub(super) sondeo: Temporizador,
    /// Vector de la interrupción de eventos (0 si se revisan por sondeo).
    pub(super) vector_eventos: core::sync::atomic::AtomicU8,
}

impl Unidad {
    /// Mapea los registros, detiene la unidad si el firmware la dejó
    /// encendida y prepara los anillos. No la enciende.
    pub(super) fn nueva(indice: usize, ivhd: &Ivhd) -> Result<Unidad, Error> {
        if ivhd.base == 0 || ivhd.base % 0x4000 != 0 {
            crate::error!("iommu: la unidad {:#06x} tiene la base de registros {:#x}, inválida", ivhd.id_aparato, ivhd.base);
            return Err(Error::FormatoInvalido);
        }
        let mut paginas = [DirFisica(0); 3];
        for i in 0..paginas.len() {
            match pagina_en_cero(0) {
                Ok(p) => paginas[i] = p,
                Err(e) => {
                    for &p in &paginas[..i] {
                        crate::memoria::fisica::liberar_pagina(p);
                    }
                    return Err(e);
                }
            }
        }
        let [comandos, eventos, semaforo] = paginas;
        let base = match zona_nucleo::mapear_mmio(DirFisica(ivhd.base), VENTANA, Cache::SinCache) {
            Ok(v) => v.0,
            Err(e) => {
                for p in paginas {
                    crate::memoria::fisica::liberar_pagina(p);
                }
                return Err(e);
            }
        };
        let unidad = Unidad {
            indice,
            fisica_registros: ivhd.base,
            segmento: ivhd.segmento,
            id_aparato: ivhd.id_aparato,
            capacidad: ivhd.capacidad,
            efr: ivhd.efr,
            banderas: ivhd.banderas,
            base,
            comandos: Candado::new(Comandos {
                anillo: fisica_a_virtual(comandos) as u64,
                cola: 0,
                semaforo_fisico: semaforo.0,
                semaforo: fisica_a_virtual(semaforo) as u64,
                secuencia: 0,
            }),
            eventos: Candado::new(Eventos { anillo: fisica_a_virtual(eventos) as u64, fisica: eventos }),
            fisica_comandos: comandos,
            sondeo: Temporizador::new(),
            vector_eventos: core::sync::atomic::AtomicU8::new(0),
        };
        unidad.apagar();
        Ok(unidad)
    }

    pub fn leer(&self, registro: u64) -> u64 {
        // SEGURIDAD: `registro` es uno de los desplazamientos de `registro`,
        // alineados a 8 y dentro de la ventana mapeada sin caché en `nueva`.
        unsafe { read_volatile((self.base + registro) as *const u64) }
    }

    pub fn escribir(&self, registro: u64, valor: u64) {
        // SEGURIDAD: como en `leer`.
        unsafe { write_volatile((self.base + registro) as *mut u64, valor) }
    }

    /// Apaga la unidad y espera a que sus anillos se detengan.
    fn apagar(&self) {
        self.escribir(registro::CONTROL, 0);
        let plazo = crate::reloj::monotonico().saturating_add(PLAZO_APAGADO_NS);
        while self.leer(registro::ESTADO) & (estado::EVENTOS_CORRIENDO | estado::COMANDOS_CORRIENDO) != 0 {
            if crate::reloj::monotonico() > plazo {
                crate::aviso!(
                    "iommu: la unidad {:#06x} no detuvo sus anillos al apagarla (estado {:#x})",
                    self.id_aparato,
                    self.leer(registro::ESTADO)
                );
                break;
            }
            crate::cpu::registros::pausa();
        }
    }

    /// Programa las tablas y enciende la unidad (sin interrupción de eventos).
    pub(super) fn encender(&self, tabla_aparatos: DirFisica, coherente: bool) {
        // Tamaño de la tabla: 2 MiB = 512 páginas (campo = páginas - 1).
        self.escribir(registro::TABLA_APARATOS, tabla_aparatos.0 | 0x1FF);
        self.escribir(registro::COMANDOS, self.fisica_comandos.0 | (LARGO_ANILLO_CODIGO << 56));
        self.escribir(registro::EVENTOS, self.eventos.lock().fisica.0 | (LARGO_ANILLO_CODIGO << 56));
        self.escribir(registro::COMANDOS_CABEZA, 0);
        self.escribir(registro::COMANDOS_COLA, 0);
        self.escribir(registro::EVENTOS_CABEZA, 0);
        self.escribir(registro::EVENTOS_COLA, 0);
        self.escribir(registro::EXCLUSION_BASE, 0);
        self.escribir(registro::EXCLUSION_LIMITE, 0);
        self.escribir(
            registro::ESTADO,
            estado::DESBORDE_EVENTOS | estado::INTERRUPCION_EVENTOS | estado::INTERRUPCION_ESPERA,
        );
        let b = self.banderas;
        let mut c = control::IOMMU | control::EVENTOS | control::COMANDOS;
        for (bandera, bit) in [
            (bandera_ivhd::HT_TUNEL, control::HT_TUNEL),
            (bandera_ivhd::PASS_PW, control::PASS_PW),
            (bandera_ivhd::RES_PASS_PW, control::RES_PASS_PW),
            (bandera_ivhd::ISOC, control::ISOC),
        ] {
            if b & bandera != 0 {
                c |= bit;
            }
        }
        if coherente {
            c |= control::COHERENTE;
        }
        self.escribir(registro::CONTROL, c);
    }

    /// Vuelve a encender una unidad que perdió su estado (el firmware la
    /// reinició: S3 o un arranque antes de restaurar una imagen de
    /// hibernación). Las tablas en memoria siguen valiendo; los anillos
    /// empiezan de cero.
    pub(super) fn volver_a_encender(&self, tabla_aparatos: DirFisica, coherente: bool) {
        self.apagar();
        self.comandos.lock().cola = 0;
        self.encender(tabla_aparatos, coherente);
    }

    /// Está encendida (el bit de la IOMMU de su registro de control).
    pub fn encendida(&self) -> bool {
        self.leer(registro::CONTROL) & control::IOMMU != 0
    }

    /// Prende o apaga la interrupción del registro de eventos.
    pub(super) fn interrupcion_eventos(&self, encendida: bool) {
        let c = self.leer(registro::CONTROL);
        let nuevo = if encendida { c | control::INTERRUPCION_EVENTOS } else { c & !control::INTERRUPCION_EVENTOS };
        self.escribir(registro::CONTROL, nuevo);
    }

    /// Reinicia el registro de eventos tras un desborde.
    pub(super) fn reiniciar_eventos(&self) {
        let c = self.leer(registro::CONTROL);
        self.escribir(registro::CONTROL, c & !control::EVENTOS);
        let plazo = crate::reloj::monotonico().saturating_add(PLAZO_APAGADO_NS);
        while self.leer(registro::ESTADO) & estado::EVENTOS_CORRIENDO != 0 && crate::reloj::monotonico() < plazo {
            crate::cpu::registros::pausa();
        }
        self.escribir(registro::EVENTOS_CABEZA, 0);
        self.escribir(registro::EVENTOS_COLA, 0);
        self.escribir(registro::ESTADO, estado::DESBORDE_EVENTOS);
        self.escribir(registro::CONTROL, c | control::EVENTOS);
    }

    pub fn admite_invalidar_todo(&self) -> bool {
        self.efr & EFR_INVALIDAR_TODO != 0
    }

    /// Encola un comando, esperando lugar en el anillo.
    fn encolar(&self, c: &mut Comandos, palabras: [u32; 4]) -> Result<(), Error> {
        let siguiente = (c.cola + 1) % ENTRADAS_ANILLO;
        let plazo = crate::reloj::monotonico().saturating_add(PLAZO_ESPERA_NS);
        while (self.leer(registro::COMANDOS_CABEZA) >> 4) % ENTRADAS_ANILLO == siguiente {
            if crate::reloj::monotonico() > plazo {
                self.informar_atasco("el anillo de comandos no avanza");
                return Err(Error::Hardware);
            }
            crate::cpu::registros::pausa();
        }
        let entrada = c.anillo + c.cola * 16;
        for (i, p) in palabras.iter().enumerate() {
            // SEGURIDAD: `entrada` está dentro de la página del anillo (índice
            // menor que 256, 16 bytes cada uno), en el mapa directo y propia
            // de esta unidad; la unidad no la lee hasta que se mueva la cola.
            unsafe { write_volatile((entrada + 4 * i as u64) as *mut u32, *p) };
        }
        c.cola = siguiente;
        self.escribir(registro::COMANDOS_COLA, c.cola << 4);
        Ok(())
    }

    fn informar_atasco(&self, que: &str) {
        crate::error!(
            "iommu: unidad {:04x}:{:#06x}: {} (estado {:#x}, control {:#x}, cabeza {:#x}, cola {:#x})",
            self.segmento,
            self.id_aparato,
            que,
            self.leer(registro::ESTADO),
            self.leer(registro::CONTROL),
            self.leer(registro::COMANDOS_CABEZA),
            self.leer(registro::COMANDOS_COLA)
        );
    }

    /// Ejecuta una serie de comandos y espera a que la unidad los termine.
    pub fn ejecutar(&self, comandos: &[[u32; 4]]) -> Result<(), Error> {
        let mut c = self.comandos.lock();
        for &palabras in comandos {
            self.encolar(&mut c, palabras)?;
        }
        self.esperar_terminacion(&mut c)
    }

    fn esperar_terminacion(&self, c: &mut Comandos) -> Result<(), Error> {
        c.secuencia = c.secuencia.wrapping_add(1).max(1);
        let secuencia = c.secuencia;
        let direccion = c.semaforo_fisico;
        let palabras = [
            (direccion as u32 & !0b111) | 1,
            ((direccion >> 32) as u32 & 0xF_FFFF) | (codigo::ESPERAR_TERMINACION << 28),
            secuencia as u32,
            (secuencia >> 32) as u32,
        ];
        self.encolar(c, palabras)?;
        let plazo = crate::reloj::monotonico().saturating_add(PLAZO_ESPERA_NS);
        // SEGURIDAD: el semáforo es una página propia de la unidad en el mapa
        // directo, alineada a 8; la unidad la escribe con `COMPLETION_WAIT`.
        while unsafe { read_volatile(c.semaforo as *const u64) } != secuencia {
            if crate::reloj::monotonico() > plazo {
                self.informar_atasco("venció la espera de terminación de comandos");
                return Err(Error::Hardware);
            }
            crate::cpu::registros::pausa();
        }
        Ok(())
    }
}

/// `INVALIDATE_DEVTAB_ENTRY`.
pub fn invalidar_aparato(id: u16) -> [u32; 4] {
    [u32::from(id), codigo::INVALIDAR_APARATO << 28, 0, 0]
}

/// `INVALIDATE_INTERRUPT_TABLE`.
pub fn invalidar_interrupciones(id: u16) -> [u32; 4] {
    [u32::from(id), codigo::INVALIDAR_INTERRUPCIONES << 28, 0, 0]
}

/// `INVALIDATE_IOMMU_ALL`.
pub fn invalidar_todo() -> [u32; 4] {
    [0, codigo::INVALIDAR_TODO << 28, 0, 0]
}

/// `INVALIDATE_IOMMU_PAGES` de `[inicio, inicio + largo)` del dominio (con las
/// entradas de directorio). Un rango se codifica como el bloque alineado de
/// potencia de dos más chico que lo cubre; si pasa de 2^51, todo el dominio.
pub fn invalidar_paginas(dominio: u16, inicio: u64, largo: u64) -> [u32; 4] {
    const PDE: u64 = 1 << 1;
    const S: u64 = 1 << 0;
    let todo = 0x7FFF_FFFF_FFFF_F000 | S | PDE;
    let direccion = match inicio.checked_add(largo.max(1) - 1) {
        None => todo,
        Some(ultimo) => {
            let primera = inicio & !(PAGINA - 1);
            let ultima = ultimo & !(PAGINA - 1);
            if primera == ultima {
                primera | PDE
            } else {
                // Bits que difieren entre la primera y la última página: el
                // bloque alineado que las contiene tiene 2^(bits) bytes.
                let bits = 64 - (primera ^ ultima).leading_zeros();
                if bits >= 52 {
                    todo
                } else {
                    let tamano = 1u64 << bits;
                    let base = primera & !(tamano - 1);
                    base | ((tamano / 2 - 1) & !(PAGINA - 1)) | S | PDE
                }
            }
        }
    };
    [0, u32::from(dominio) | (codigo::INVALIDAR_PAGINAS << 28), direccion as u32, (direccion >> 32) as u32]
}

/// Bytes de una página del anillo (para comprobar en tiempo de compilación).
const _: () = assert!(ENTRADAS_ANILLO * 16 == PAGINA);
