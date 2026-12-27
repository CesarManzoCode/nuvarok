//! El motor de cola de órdenes de eMMC (CQHCI): hasta 32 tareas en vuelo que la
//! tarjeta ordena como quiera.

use alloc::format;
use alloc::string::String;

use controlador::espera;
use controlador::pci::{Coherente, Dma, Tramo, dma};
use controlador::{Causa, Fallo};

use crate::anfitrion::Anfitrion;

mod reg {
    pub const VERSION: usize = 0x00;
    pub const CONFIGURACION: usize = 0x08;
    pub const CONTROL: usize = 0x0C;
    pub const ESTADO: usize = 0x10;
    pub const ESTADO_HABILITADO: usize = 0x14;
    pub const SENALES: usize = 0x18;
    pub const AGRUPAR: usize = 0x1C;
    pub const LISTA_BAJA: usize = 0x20;
    pub const LISTA_ALTA: usize = 0x24;
    pub const TIMBRE: usize = 0x28;
    pub const TERMINADAS: usize = 0x2C;
    pub const DIRECCION: usize = 0x44;
    pub const ERROR_TAREA: usize = 0x54;
}

const CFG_HABILITAR: u32 = 1;
const CFG_TAREA_128: u32 = 1 << 8;
const CTL_PARAR: u32 = 1;
const CTL_VACIAR: u32 = 1 << 8;
const IS_PARADO: u32 = 1 << 0;
const IS_TERMINADA: u32 = 1 << 1;
const IS_ERROR_RESPUESTA: u32 = 1 << 2;
const IS_VACIADO: u32 = 1 << 3;
const IS_CIFRADO: u32 = (1 << 4) | (1 << 5);
const INTERRUPCIONES: u32 = IS_TERMINADA | IS_ERROR_RESPUESTA | IS_CIFRADO;

/// Atributos de un descriptor: válido, fin, interrupción y acción en 5:3.
const VALIDO: u32 = 1 << 0;
const FIN: u32 = 1 << 1;
const INT: u32 = 1 << 2;
const ACCION_TAREA: u32 = 5 << 3;
const ACCION_DATOS: u32 = 4 << 3;
const ACCION_ENLACE: u32 = 6 << 3;
const FORZAR_AL_MEDIO: u32 = 1 << 6;
const DEL_APARATO: u32 = 1 << 12;

pub const TAREAS: usize = 32;
/// Un descriptor de datos cubre hasta 64 KiB (el largo 0).
pub const BYTES_POR_DESCRIPTOR: usize = 65536;

pub struct Cola {
    tareas: Coherente,
    datos: Coherente,
    largo_tarea: usize,
    largo_enlace: usize,
    largo_dato: usize,
    por_tarea: usize,
    larga: bool,
}

impl Cola {
    /// `larga`: direcciones de 64 bits. `corta`: descriptores de datos de 12
    /// bytes en vez de 16 (Intel).
    pub fn nueva(dma: &Dma, larga: bool, corta: bool, por_tarea: usize) -> Result<Cola, Fallo> {
        let por_tarea = por_tarea.clamp(1, 128);
        let largo_tarea = if larga { 16 } else { 8 };
        let largo_enlace = if larga { 16 } else { 8 };
        let largo_dato = match (larga, corta) {
            (false, _) => 8,
            (true, true) => 12,
            (true, false) => 16,
        };
        let tareas = dma.coherente(TAREAS * (largo_tarea + largo_enlace))?;
        let datos = dma.coherente(TAREAS * por_tarea * largo_dato)?;
        let cola = Cola { tareas, datos, largo_tarea, largo_enlace, largo_dato, por_tarea, larga };
        for tarea in 0..TAREAS {
            let enlace = cola.enlace(tarea);
            let destino = cola.datos.bus_en(tarea * por_tarea * largo_dato);
            cola.tareas.escribir(enlace, VALIDO | ACCION_ENLACE);
            cola.tareas.escribir(enlace + 4, destino as u32);
            if larga {
                cola.tareas.escribir(enlace + 8, (destino >> 32) as u32);
            }
        }
        Ok(cola)
    }

    fn enlace(&self, tarea: usize) -> usize {
        tarea * (self.largo_tarea + self.largo_enlace) + self.largo_tarea
    }

    pub fn por_tarea(&self) -> usize {
        self.por_tarea
    }

    /// Enciende el motor para la tarjeta de dirección `rca`. La eMMC ya tiene que
    /// estar en modo de cola.
    pub fn activar(&mut self, a: &mut dyn Anfitrion, rca: u16) -> Result<(), Fallo> {
        a.modo_cola(true)?;
        let mut cfg = a.cola_leer(reg::CONFIGURACION);
        if cfg == u32::MAX {
            return Err(Fallo::protocolo(format!("el motor de cola no contesta (versión {:#x})", a.cola_leer(reg::VERSION))));
        }
        // La configuración no se cambia con el motor encendido.
        if cfg & CFG_HABILITAR != 0 {
            a.cola_escribir(reg::CONFIGURACION, cfg & !CFG_HABILITAR);
        }
        cfg &= !(CFG_HABILITAR | CFG_TAREA_128 | (1 << 12) | (1 << 1));
        if self.larga {
            cfg |= CFG_TAREA_128;
        }
        a.cola_escribir(reg::CONFIGURACION, cfg);
        a.cola_escribir(reg::LISTA_BAJA, self.tareas.bus() as u32);
        a.cola_escribir(reg::LISTA_ALTA, (self.tareas.bus() >> 32) as u32);
        a.cola_escribir(reg::DIRECCION, u32::from(rca));
        a.cola_escribir(reg::AGRUPAR, 0);
        a.cola_escribir(reg::ESTADO_HABILITADO, 0);
        a.cola_escribir(reg::SENALES, 0);
        a.cola_escribir(reg::CONFIGURACION, cfg | CFG_HABILITAR);
        if a.cola_leer(reg::CONTROL) & CTL_PARAR != 0 {
            a.cola_escribir(reg::CONTROL, 0);
        }
        let pendiente = a.cola_leer(reg::ESTADO);
        a.cola_escribir(reg::ESTADO, pendiente);
        a.cola_escribir(reg::ESTADO_HABILITADO, INTERRUPCIONES | IS_PARADO | IS_VACIADO);
        a.cola_escribir(reg::SENALES, INTERRUPCIONES);
        Ok(())
    }

    /// Escribe la tarea y su lista de datos; `tocar` la lanza.
    #[allow(clippy::too_many_arguments)]
    pub fn poner(&mut self, tarea: usize, sector: u32, sectores: u32, escribe: bool, forzar: bool, tramos: &[Tramo]) -> Result<(), Fallo> {
        if tarea >= TAREAS || tramos.is_empty() || tramos.len() > self.por_tarea || sectores == 0 || sectores > 0xFFFF {
            return Err(Fallo::nuevo(Causa::Argumento, format!("tarea {} de {} sectores en {} tramos", tarea, sectores, tramos.len())));
        }
        let base = tarea * self.por_tarea * self.largo_dato;
        for (i, t) in tramos.iter().enumerate() {
            if t.largo == 0 || t.largo > BYTES_POR_DESCRIPTOR || (!self.larga && t.bus >> 32 != 0) {
                return Err(Fallo::nuevo(Causa::Argumento, format!("tramo DMA de {} bytes en {:#x}", t.largo, t.bus)));
            }
            let d = base + i * self.largo_dato;
            let fin = if i + 1 == tramos.len() { FIN } else { 0 };
            self.datos.escribir(d, VALIDO | fin | ACCION_DATOS | ((t.largo as u32 & 0xFFFF) << 16));
            self.datos.escribir(d + 4, t.bus as u32);
            if self.larga {
                self.datos.escribir(d + 8, (t.bus >> 32) as u32);
            }
        }
        let d = tarea * (self.largo_tarea + self.largo_enlace);
        let mut bajo = VALIDO | FIN | INT | ACCION_TAREA | (sectores << 16);
        if !escribe {
            bajo |= DEL_APARATO;
        }
        if forzar {
            bajo |= FORZAR_AL_MEDIO;
        }
        self.tareas.escribir(d, bajo);
        self.tareas.escribir(d + 4, sector);
        if self.larga {
            self.tareas.escribir(d + 8, 0u32);
            self.tareas.escribir(d + 12, 0u32);
        }
        Ok(())
    }

    pub fn tocar(&mut self, a: &mut dyn Anfitrion, mascara: u32) {
        if mascara != 0 {
            dma::publicar();
            a.cola_escribir(reg::TIMBRE, mascara);
        }
    }

    /// Tareas terminadas y, si el motor informa un error, qué pasó.
    pub fn recoger(&mut self, a: &mut dyn Anfitrion) -> (u32, Option<String>) {
        let estado = a.cola_leer(reg::ESTADO);
        if estado == u32::MAX {
            return (0, Some(String::from("el motor de cola dejó de contestar")));
        }
        a.cola_escribir(reg::ESTADO, estado);
        let mut terminadas = 0;
        if estado & IS_TERMINADA != 0 {
            terminadas = a.cola_leer(reg::TERMINADAS);
            a.cola_escribir(reg::TERMINADAS, terminadas);
            dma::recoger();
        }
        let error = (estado & (IS_ERROR_RESPUESTA | IS_CIFRADO) != 0)
            .then(|| format!("CQHCI: estado {:#x}, TERRI {:#010x}", estado, a.cola_leer(reg::ERROR_TAREA)));
        (terminadas, error)
    }

    fn parar_motor(&mut self, a: &mut dyn Anfitrion) -> bool {
        let control = a.cola_leer(reg::CONTROL);
        if control & CTL_PARAR != 0 {
            return true;
        }
        a.cola_escribir(reg::CONTROL, control | CTL_PARAR);
        espera::hasta(500_000, || a.cola_leer(reg::CONTROL) & CTL_PARAR != 0)
    }

    /// Para el motor y vuelve al controlador de órdenes sueltas. No debe haber
    /// tareas en vuelo (o ya se dan por perdidas).
    pub fn parar(&mut self, a: &mut dyn Anfitrion) -> Result<(), Fallo> {
        let paro = self.parar_motor(a);
        a.cola_escribir(reg::SENALES, 0);
        a.cola_escribir(reg::ESTADO_HABILITADO, 0);
        if a.cola_leer(reg::TIMBRE) != 0 {
            a.cola_escribir(reg::CONTROL, CTL_PARAR | CTL_VACIAR);
            espera::hasta(20_000, || a.cola_leer(reg::TIMBRE) == 0);
        }
        let cfg = a.cola_leer(reg::CONFIGURACION);
        a.cola_escribir(reg::CONFIGURACION, cfg & !CFG_HABILITAR);
        a.modo_cola(false)?;
        if !paro {
            return Err(Fallo::plazo("el motor de cola no paró en 500 ms"));
        }
        Ok(())
    }
}
