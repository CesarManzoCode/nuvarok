//! Invalidación: la cola de descriptores y, donde no existe, los registros
//! (especificación, 6.5).
//!
//! Cada lote termina con una espera que escribe un número de secuencia en
//! memoria; quien lo mandó gira mirando ese número con un plazo, así que se
//! puede usar con las interrupciones apagadas. El candado de la cola se tiene
//! hasta que el lote termina: nunca hay dos lotes a la vez. La unidad respeta
//! sola el orden contexto → PASID → IOTLB → TLB del aparato.

use core::ptr::{read_volatile, write_volatile};

use comun::llamadas::Error;

use super::super::pagina_en_cero;
use super::registros::{self as r, cap, fallos, mando};
use super::unidad::{Unidad, esperar};
use crate::memoria::{DirFisica, PAGINA, fisica_a_virtual};

const PLAZO_NS: u64 = 200_000_000;
/// Con un TLB de aparato en el lote, la respuesta depende del aparato.
const PLAZO_APARATO_NS: u64 = 2_000_000_000;
/// Dirección con la que un aparato invalida todo su TLB (con S en 1).
const TODO_EL_APARATO: u64 = 0x7FFF_FFFF_FFFF_F000;

/// Un pedido de invalidación.
#[derive(Clone, Copy, Debug)]
pub enum Orden {
    ContextoTodo,
    ContextoAparato { dominio: u16, id: u16 },
    PasidTodo,
    PasidDominio { dominio: u16 },
    IotlbTodo,
    /// Todo lo de un dominio, sea cual sea el nivel de sus tablas.
    IotlbDominio { dominio: u16 },
    /// 2^`orden` páginas desde `direccion`, alineada a ese tamaño.
    IotlbPaginas { dominio: u16, direccion: u64, orden: u8 },
    /// Lo mismo con tablas de primer nivel (PASID 0).
    PrimerNivelPaginas { dominio: u16, direccion: u64, orden: u8 },
    /// Todo el TLB de un aparato con ATS; `pendientes`, los pedidos que acepta.
    TlbAparato { id: u16, pendientes: u8 },
    RemapeoTodo,
    /// 2^`orden` entradas desde `indice`, alineado a esa cantidad.
    Remapeo { indice: u16, orden: u8 },
}

/// La cola de una unidad. `anillo` en 0: la unidad no tiene cola.
pub struct Cola {
    fisica: DirFisica,
    anillo: u64,
    semaforo: DirFisica,
    /// Próxima entrada a escribir.
    fin: u64,
    secuencia: u32,
}

impl Cola {
    pub fn nueva(existe: bool) -> Result<Cola, Error> {
        if !existe {
            return Ok(Cola { fisica: DirFisica(0), anillo: 0, semaforo: DirFisica(0), fin: 0, secuencia: 0 });
        }
        let fisica = pagina_en_cero(0)?;
        let semaforo = pagina_en_cero(0)?;
        Ok(Cola { fisica, anillo: fisica_a_virtual(fisica) as u64, semaforo, fin: 0, secuencia: 0 })
    }
}

impl Unidad {
    /// Bytes de un descriptor: 32 en modo escalable, 16 en el heredado.
    fn ancho(&self) -> u64 {
        if self.escalable() { 32 } else { 16 }
    }

    /// Enciende la cola vacía. La unidad debe tenerla apagada.
    pub(super) fn encender_cola(&self) -> Result<(), Error> {
        let mut c = self.cola.lock();
        if c.anillo == 0 {
            return Ok(());
        }
        c.fin = 0;
        self.escribir64(r::COLA_FIN, 0);
        let ancha = if self.escalable() { r::COLA_ANCHA } else { 0 };
        // Tamaño 0: una página.
        self.escribir64(r::COLA_DIRECCION, c.fisica.0 | ancha);
        self.mandar(mando::COLA, true, "encender la cola de invalidación")
    }

    /// Los dos primeros enteros del descriptor; los demás van en cero.
    fn descriptor(&self, o: Orden) -> [u64; 2] {
        let dominio = |d: u16| u64::from(d) << 16;
        let mut drenar = 0;
        if self.cap & cap::DRENAR_ESCRITURAS != 0 {
            drenar |= 1 << 6;
        }
        if self.cap & cap::DRENAR_LECTURAS != 0 {
            drenar |= 1 << 7;
        }
        match o {
            Orden::ContextoTodo => [0x1 | 0b01 << 4, 0],
            Orden::ContextoAparato { dominio: d, id } => [0x1 | 0b11 << 4 | dominio(d) | u64::from(id) << 32, 0],
            Orden::PasidTodo => [0x7 | 0b11 << 4, 0],
            Orden::PasidDominio { dominio: d } => [0x7 | dominio(d), 0],
            Orden::IotlbTodo => [0x2 | 0b01 << 4 | drenar, 0],
            Orden::IotlbDominio { dominio: d } => [0x2 | 0b10 << 4 | drenar | dominio(d), 0],
            Orden::IotlbPaginas { dominio: d, direccion, orden } => {
                [0x2 | 0b11 << 4 | drenar | dominio(d), direccion | u64::from(orden)]
            }
            Orden::PrimerNivelPaginas { dominio: d, direccion, orden } => {
                [0x6 | 0b11 << 4 | dominio(d), direccion | u64::from(orden)]
            }
            Orden::TlbAparato { id, pendientes } => {
                // Con freno, la unidad pide además la función física: aquí es
                // la misma, porque el núcleo no enciende funciones virtuales.
                let fisica = if self.tiene(r::ecap::FRENO_TLB) {
                    u64::from(id & 0xF) << 12 | u64::from(id >> 4) << 52
                } else {
                    0
                };
                [0x3 | u64::from(pendientes & 0x1F) << 16 | u64::from(id) << 32 | fisica, TODO_EL_APARATO | 1]
            }
            Orden::RemapeoTodo => [0x4, 0],
            Orden::Remapeo { indice, orden } => [0x4 | 1 << 4 | u64::from(orden) << 27 | u64::from(indice) << 32, 0],
        }
    }

    /// Ejecuta las órdenes y espera a que la unidad las termine. Con error, lo
    /// que se quería olvidar puede seguir guardado.
    pub fn invalidar(&self, ordenes: &[Orden]) -> Result<(), Error> {
        let mut c = self.cola.lock();
        if c.anillo == 0 {
            return ordenes.iter().try_for_each(|&o| self.por_registros(o));
        }
        let entradas = PAGINA / self.ancho();
        // Un lote con su espera entra siempre; la cola nunca se llena del todo.
        for lote in ordenes.chunks(entradas as usize / 2) {
            self.mandar_lote(&mut c, lote, entradas)?;
        }
        Ok(())
    }

    fn escribir_descriptor(&self, c: &Cola, indice: u64, d: [u64; 2]) {
        let p = (c.anillo + indice * self.ancho()) as *mut u64;
        for (i, w) in [d[0], d[1], 0, 0].into_iter().take(self.ancho() as usize / 8).enumerate() {
            // SEGURIDAD: la entrada está dentro de la página propia del anillo
            // (índice menor que las entradas de la página); la unidad no la lee
            // hasta que se mueva el fin de la cola.
            unsafe { write_volatile(p.add(i), w) };
        }
    }

    fn mandar_lote(&self, c: &mut Cola, lote: &[Orden], entradas: u64) -> Result<(), Error> {
        let cabeza = || self.leer64(r::COLA_CABEZA) / self.ancho() % entradas;
        // Un lote anterior que venció puede seguir en la cola.
        let libres = |fin: u64| (cabeza() + entradas - fin - 1) % entradas;
        if !esperar(PLAZO_NS, || libres(c.fin) > lote.len() as u64) {
            self.informar_cola("la cola de invalidación está llena y no avanza");
            return Err(Error::Hardware);
        }
        c.secuencia = c.secuencia.wrapping_add(1).max(1);
        let secuencia = c.secuencia;
        for &o in lote {
            self.escribir_descriptor(c, c.fin, self.descriptor(o));
            c.fin = (c.fin + 1) % entradas;
        }
        // Espera con escritura de estado (SW).
        self.escribir_descriptor(c, c.fin, [0x5 | 1 << 5 | u64::from(secuencia) << 32, c.semaforo.0]);
        c.fin = (c.fin + 1) % entradas;
        self.escribir64(r::COLA_FIN, c.fin * self.ancho());

        let semaforo = fisica_a_virtual(c.semaforo) as *const u32;
        // SEGURIDAD: página propia de la cola en el mapa directo, alineada; la
        // unidad la escribe con coherencia.
        let terminado = || unsafe { read_volatile(semaforo) } == secuencia;
        let error = || self.leer32(r::FALLOS_ESTADO) & (fallos::COLA | fallos::VENCIDA) != 0;
        let con_aparato = lote.iter().any(|o| matches!(o, Orden::TlbAparato { .. }));
        let a_tiempo = esperar(if con_aparato { PLAZO_APARATO_NS } else { PLAZO_NS }, || terminado() || error());
        if terminado() {
            return Ok(());
        }
        if !a_tiempo {
            self.informar_cola("venció la espera de una invalidación");
            return Err(Error::Hardware);
        }
        self.recuperar_cola(c, lote, entradas);
        Err(Error::Hardware)
    }

    /// La unidad detuvo la cola: dice por qué y la deja andando. El lote se
    /// da por fallado.
    fn recuperar_cola(&self, c: &mut Cola, lote: &[Orden], entradas: u64) {
        let estado = self.leer32(r::FALLOS_ESTADO);
        let detalle = self.leer64(r::COLA_ERROR);
        if estado & fallos::COLA != 0 {
            let cabeza = self.leer64(r::COLA_CABEZA) / self.ancho() % entradas;
            let que = match detalle & 0xF {
                1 => "fin de cola inválido",
                2 => "error al leer el descriptor",
                3 => "tipo de descriptor inválido",
                4 => "campo reservado con valor",
                5 => "ancho de descriptor inválido",
                6 => "fin de cola desalineado",
                7 => "modo de tabla raíz inválido",
                _ => "sin detalle",
            };
            crate::error!(
                "iommu: la unidad {} rechazó la entrada {} de su cola de invalidación: {} (detalle {:#x}, lote {:x?})",
                self.indice + 1,
                cabeza,
                que,
                detalle,
                lote
            );
            // Se cambia por una espera sin efecto para que la cola siga.
            self.escribir_descriptor(c, cabeza, [0x5 | 1 << 5, c.semaforo.0 + 8]);
        }
        if estado & fallos::VENCIDA != 0 {
            crate::error!(
                "iommu: un aparato no respondió a la invalidación de su TLB en la unidad {} (identificador {:#06x}, lote {:x?})",
                self.indice + 1,
                (detalle >> 32) as u16,
                lote
            );
        }
        // Al limpiarlos la unidad sigue; se le da tiempo de vaciar la cola.
        self.escribir32(r::FALLOS_ESTADO, estado & (fallos::COLA | fallos::VENCIDA | fallos::RESPUESTA));
        if !esperar(PLAZO_NS, || self.leer64(r::COLA_CABEZA) / self.ancho() % entradas == c.fin) {
            self.informar_cola("la cola de invalidación no siguió después del error");
        }
        // Mientras hubo un error sin limpiar, la unidad no avisó de fallos nuevos.
        super::fallos::procesar(self);
    }

    fn informar_cola(&self, que: &str) {
        crate::error!(
            "iommu: unidad {} ({:#x}): {} (estado {:#010x}, fallos {:#010x}, cabeza {:#x}, fin {:#x}, detalle {:#x})",
            self.indice + 1,
            self.base_fisica,
            que,
            self.leer32(r::ESTADO),
            self.leer32(r::FALLOS_ESTADO),
            self.leer64(r::COLA_CABEZA),
            self.leer64(r::COLA_FIN),
            self.leer64(r::COLA_ERROR)
        );
    }

    /// Invalidación por registros, para unidades sin cola. Se llama con el
    /// candado de la cola tomado.
    fn por_registros(&self, o: Orden) -> Result<(), Error> {
        let iotlb = ((self.ecap >> 8) & 0x3FF) * 16;
        let mut drenar = 0;
        if self.cap & cap::DRENAR_ESCRITURAS != 0 {
            drenar |= 1 << 48;
        }
        if self.cap & cap::DRENAR_LECTURAS != 0 {
            drenar |= 1 << 49;
        }
        let dominio = |d: u16| u64::from(d) << 32;
        let (registro, valor, hecho) = match o {
            Orden::ContextoTodo => (r::CONTEXTO, 0b01 << 61, r::CONTEXTO_HECHO),
            Orden::ContextoAparato { dominio, id } => {
                (r::CONTEXTO, 0b11 << 61 | u64::from(id) << 16 | u64::from(dominio), r::CONTEXTO_HECHO)
            }
            Orden::IotlbTodo => (iotlb + 8, 0b01 << 60 | drenar, r::IOTLB_HECHO),
            Orden::IotlbDominio { dominio: d } => (iotlb + 8, 0b10 << 60 | drenar | dominio(d), r::IOTLB_HECHO),
            Orden::IotlbPaginas { dominio: d, direccion, orden } => {
                self.escribir64(iotlb, direccion | u64::from(orden));
                (iotlb + 8, 0b11 << 60 | drenar | dominio(d), r::IOTLB_HECHO)
            }
            // Lo demás solo existe con cola; quien lo pide ya lo comprobó.
            _ => return Err(Error::NoSoportado),
        };
        let libre = || self.leer64(registro) & r::PEDIDO == 0;
        if esperar(PLAZO_NS, libre) {
            self.escribir64(registro, r::PEDIDO | valor);
            if esperar(PLAZO_NS, libre) && self.leer64(registro) & hecho != 0 {
                return Ok(());
            }
        }
        crate::error!(
            "iommu: la unidad {} no hizo la invalidación {:x?} (registro {:#x} = {:#x}, fallos {:#010x})",
            self.indice + 1,
            o,
            registro,
            self.leer64(registro),
            self.leer32(r::FALLOS_ESTADO)
        );
        Err(Error::Hardware)
    }
}
