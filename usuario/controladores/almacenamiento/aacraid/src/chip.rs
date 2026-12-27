//! La unidad de mensajes de cada generación: registros, buzones, salud del
//! firmware y reinicio. Cuatro formas: `Rx` (i960 y sucesores, series 2 a 5),
//! `Rkt` (lo mismo con el buzón corrido), `Src` (serie 6) y `Srcv` (7 y 8).

use alloc::format;

use controlador::Fallo;
use controlador::espera;
use controlador::pci::Registros;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Unidad {
    Rx,
    Rkt,
    Src,
    Srcv,
}

impl Unidad {
    pub fn es_src(self) -> bool {
        matches!(self, Unidad::Src | Unidad::Srcv)
    }

    /// Dónde empieza el buzón de órdenes síncronas en el BAR 0.
    pub fn buzon(self) -> usize {
        match self {
            Unidad::Rx => 0x50,
            Unidad::Rkt => 0x1000,
            Unidad::Src => 0x7fc60,
            Unidad::Srcv => 0x1000,
        }
    }

    /// Cuánto del BAR 0 hay que ver para llegar al buzón.
    pub fn largo_registros(self) -> usize {
        self.buzon() + 0x20
    }

    pub fn nombre(self) -> &'static str {
        match self {
            Unidad::Rx => "Rx",
            Unidad::Rkt => "Rocket",
            Unidad::Src => "SRC",
            Unidad::Srcv => "SRCv",
        }
    }
}

/// Unidad de las series 2 a 5.
pub mod rx {
    pub const DATO_0: usize = 0x18;
    pub const TIMBRE_ENTRADA: usize = 0x20;
    pub const TIMBRE_SALIDA: usize = 0x2c;
    pub const MASCARA: usize = 0x34;
    pub const RESERVADO_REINICIO: usize = 0x38;
    pub const COLA_ENTRADA: usize = 0x40;
    pub const COLA_SALIDA: usize = 0x44;
    pub const MASCARA_TODO: u8 = 0xff;
    pub const MASCARA_PRODUCTOR: u8 = 0xfb;
    pub const MASCARA_MENSAJE: u8 = 0xf7;
}

/// Unidad de la serie 6 en adelante.
pub mod src {
    pub const IOAR0: usize = 0x18;
    pub const TIMBRE_ENTRADA: usize = 0x20;
    pub const MASCARA: usize = 0x34;
    pub const TIMBRE_SALIDA: usize = 0x9c;
    pub const TIMBRE_SALIDA_LIMPIAR: usize = 0xa0;
    pub const SCR0: usize = 0xb0;
    pub const ESTADO: usize = 0xbc;
    pub const COLA_BAJA: usize = 0xc0;
    pub const COLA_ALTA: usize = 0xc4;
    pub const TIMBRE_SALIDA_MSI: usize = 0xc8;
    pub const COLA_NATIVA_BAJA: usize = 0xd0;
    pub const COLA_NATIVA_ALTA: usize = 0xd4;
    pub const CAMBIO_REINICIO_SUAVE: usize = 0x4000;

    pub const CORRIMIENTO_SALIDA: u32 = 12;
    pub const CORRIMIENTO_ENTRADA: u32 = 9;
    pub const MASCARA_TODO: u32 = 0xffff_ffff;
    pub const MASCARA_LINEA: u32 = 0xffff_fffb;
    pub const MASCARA_MSIX: u32 = 0xffff_fffa;
    pub const REINICIO_IOP: u32 = 0x100;
    pub const RESPUESTA_DE_ENERGIA: u32 = 1 << 1;
    pub const AVISO_PENDIENTE: u32 = 1 << 6;
    pub const LECTURA_MSI: u32 = 0x1000;
    pub const AVISO_MSI: u32 = 0x40000;
    pub const AVISO_ATENDIDO: u32 = 1 << 23;
    pub const INTERRUPCIONES_PMC: u32 = 1 << 28 | 1 << 27 | 1 << 26 | 1 << 25 | 1 << 4 | 1 << 3 | 1 << 2 | 1 << 1;
}

/// Órdenes del buzón síncrono.
pub mod buzon {
    pub const INICIAR: u32 = 0x05;
    pub const PROPIEDADES: u32 = 0x19;
    pub const PREFERENCIAS: u32 = 0x26;
    pub const REINICIO_IOP: u32 = 0x1000;
    pub const REINICIO_IOP_SIEMPRE: u32 = 0x1001;
}

/// Bits del estado del firmware.
pub const AUTOPRUEBA_FALLO: u32 = 0x4;
pub const PANICO_MONITOR: u32 = 0x20;
pub const ARRANCANDO: u32 = 0x40;
pub const FUNCIONANDO: u32 = 0x80;
pub const PANICO: u32 = 0x100;
pub const GRABANDO: u32 = 0x2000;
pub const GRABADO_BIEN: u32 = 0x4000;
pub const GRABADO_MAL: u32 = 0x8000;

pub struct Chip {
    pub unidad: Unidad,
    pub reg: Registros,
    /// El firmware quedó en MSI-X: el aviso de respuesta se mira en otro registro.
    pub msix: bool,
}

impl Chip {
    pub fn estado(&self) -> u32 {
        let v = match self.unidad {
            Unidad::Rx | Unidad::Rkt => self.reg.leer32(rx::DATO_0),
            _ => self.reg.leer32(src::ESTADO),
        };
        v
    }

    pub fn ausente(&self) -> bool {
        self.estado() == u32::MAX
    }

    /// Lo que dice mal el firmware, si algo.
    pub fn falla(&self) -> Option<Fallo> {
        let e = self.estado();
        if e == u32::MAX {
            return Some(Fallo::ausente("el controlador"));
        }
        let que = if e & PANICO != 0 {
            "el núcleo del firmware entró en pánico"
        } else if e & AUTOPRUEBA_FALLO != 0 {
            "falló la autoprueba del controlador"
        } else if e & PANICO_MONITOR != 0 {
            "el monitor del controlador entró en pánico"
        } else if e & FUNCIONANDO == 0 {
            "el firmware dejó de estar en marcha"
        } else {
            return None;
        };
        Some(Fallo::protocolo(format!("{} (estado {:#010x}, código {:#04x})", que, e, (e >> 16) & 0xff)))
    }

    pub fn tapar(&self) {
        match self.unidad {
            Unidad::Rx | Unidad::Rkt => self.reg.escribir8(rx::MASCARA, rx::MASCARA_TODO),
            _ => self.reg.escribir32(src::MASCARA, src::MASCARA_TODO),
        }
        self.reg.asentar(self.unidad.buzon());
    }

    /// Manda una orden por el buzón y espera. Devuelve los buzones 0 a 5.
    pub fn orden(&mut self, que: u32, p: [u32; 4], plazo_us: u64) -> Result<[u32; 6], Fallo> {
        let b = self.unidad.buzon();
        self.reg.escribir32(b, que);
        for (n, v) in p.iter().enumerate() {
            self.reg.escribir32(b + 4 * (n + 1), *v);
        }
        let listo = if self.unidad.es_src() {
            self.reg.escribir32(src::TIMBRE_SALIDA_LIMPIAR, 1 << src::CORRIMIENTO_SALIDA);
            self.reg.escribir32(src::MASCARA, src::MASCARA_TODO);
            self.reg.asentar(src::MASCARA);
            self.reg.escribir32(src::TIMBRE_ENTRADA, 1 << src::CORRIMIENTO_ENTRADA);
            let reg = &self.reg;
            let msix = &mut self.msix;
            espera::hasta(plazo_us, || {
                // La respuesta puede venir por el registro de MSI aunque no se haya
                // pedido: el firmware quedó así.
                let msi = reg.leer32(src::TIMBRE_SALIDA_MSI) & src::LECTURA_MSI != 0;
                if !*msix {
                    let linea = reg.leer32(src::TIMBRE_SALIDA) >> src::CORRIMIENTO_SALIDA;
                    if linea & 1 != 0 {
                        reg.escribir32(src::TIMBRE_SALIDA_LIMPIAR, 1 << src::CORRIMIENTO_SALIDA);
                        return true;
                    }
                    if msi {
                        *msix = true;
                    }
                }
                if *msix && msi {
                    reg.escribir32(src::TIMBRE_ENTRADA, reg.leer32(src::TIMBRE_ENTRADA) | 0x10);
                    return true;
                }
                false
            })
        } else {
            self.reg.escribir32(rx::TIMBRE_SALIDA, 1);
            self.reg.escribir8(rx::MASCARA, rx::MASCARA_TODO);
            let _ = self.reg.leer8(rx::MASCARA);
            self.reg.escribir32(rx::TIMBRE_ENTRADA, 1);
            let reg = &self.reg;
            espera::hasta(plazo_us, || {
                let v = reg.leer32(rx::TIMBRE_SALIDA);
                if v != u32::MAX && v & 1 != 0 {
                    reg.escribir32(rx::TIMBRE_SALIDA, 1);
                    true
                } else {
                    false
                }
            })
        };
        if !listo {
            return Err(Fallo::plazo(&format!("la orden {:#x} del buzón (estado {:#010x})", que, self.estado())));
        }
        let mut r = [0u32; 6];
        for (n, v) in r.iter_mut().enumerate() {
            *v = self.reg.leer32(b + 4 * n);
        }
        Ok(r)
    }

    /// Espera a que el firmware esté en marcha.
    pub fn esperar_firmware(&self, plazo_s: u64) -> Result<(), Fallo> {
        if self.unidad.es_src() && self.estado() & GRABANDO != 0 && self.estado() != u32::MAX {
            if !espera::hasta(180_000_000, || self.estado() & (GRABADO_BIEN | GRABADO_MAL) != 0) {
                return Err(Fallo::plazo("la grabación de firmware pendiente"));
            }
            espera::pausa_ms(10_000);
        }
        let listo = espera::hasta(plazo_s.saturating_mul(1_000_000), || {
            let e = self.estado();
            e != u32::MAX && e & (FUNCIONANDO | PANICO | AUTOPRUEBA_FALLO | PANICO_MONITOR) != 0
        });
        match self.falla() {
            None => Ok(()),
            Some(f) if listo => Err(f),
            Some(f) => Err(f.en("esperar que el firmware arranque")),
        }
    }

    /// Reinicia el firmware. Sirve para sacarlo de un pánico o de un cuelgue.
    pub fn reiniciar(&mut self, suave: bool) -> Result<(), Fallo> {
        self.tapar();
        if self.unidad.es_src() {
            // Sin respuesta no importa: lo que reinicia es el timbre de después.
            let _ = self.orden(buzon::REINICIO_IOP_SIEMPRE, [0; 4], 10_000_000);
            self.fuera_msix();
            self.limpiar_estado();
            self.reg.escribir32(src::TIMBRE_ENTRADA, src::REINICIO_IOP);
            espera::pausa_ms(5000);
            if self.arranco() {
                return Ok(());
            }
            if !suave || self.reg.largo() < src::CAMBIO_REINICIO_SUAVE + 4 {
                return Err(Fallo::protocolo(format!("el reinicio no devolvió el firmware (estado {:#010x})", self.estado())));
            }
            self.limpiar_estado();
            self.reg.cambiar32(src::CAMBIO_REINICIO_SUAVE, 0, 1);
            espera::pausa_ms(20_000);
            self.msix = false;
            if self.arranco() {
                return Ok(());
            }
            Err(Fallo::protocolo(format!("el reinicio suave no devolvió el firmware (estado {:#010x})", self.estado())))
        } else {
            let primero = self.orden(buzon::REINICIO_IOP_SIEMPRE, [0; 4], 30_000_000);
            let r = match primero {
                Ok(r) if r[0] == 1 || r[0] == 0x3803_000f => r,
                _ => self.orden(buzon::REINICIO_IOP, [0; 4], 30_000_000)?,
            };
            if r[0] == 0x3803_000f {
                self.reg.escribir32(rx::RESERVADO_REINICIO, 3);
            } else if r[0] != 1 {
                return Err(Fallo::protocolo(format!("el firmware rechazó el reinicio con {:#x}", r[0])));
            }
            espera::pausa_ms(5000);
            self.esperar_firmware(300)
        }
    }

    /// Espera al firmware mientras diga que está arrancando.
    fn arranco(&self) -> bool {
        let mut vueltas = 0u32;
        loop {
            let e = self.estado();
            if e != u32::MAX && e & FUNCIONANDO != 0 {
                return true;
            }
            // Cada vuelta son 100 ms: 3 minutos sin arrancar, o 10 arrancando.
            let tope = if e != u32::MAX && e & ARRANCANDO != 0 { 6000 } else { 1800 };
            if vueltas >= tope {
                return false;
            }
            vueltas += 1;
            espera::pausa_ms(100);
        }
    }

    fn limpiar_estado(&self) {
        let e = self.estado();
        let v = if e == u32::MAX || e & PANICO != 0 { 0 } else { e };
        self.reg.escribir32(src::ESTADO, v & 0x1_0000);
        self.reg.asentar(src::ESTADO);
    }

    fn cambiar_entrada(&self, quitar: u32, poner: u32) {
        let v = self.reg.leer32(src::TIMBRE_ENTRADA);
        self.reg.escribir32(src::TIMBRE_ENTRADA, v & !quitar | poner);
        self.reg.asentar(src::TIMBRE_ENTRADA);
    }

    pub fn entrar_msix(&mut self) {
        self.cambiar_entrada(0, 0x40);
        self.reg.escribir32(src::IOAR0, src::INTERRUPCIONES_PMC);
        let m = self.reg.leer32(src::MASCARA);
        self.reg.escribir32(src::MASCARA, m & !(1 << 2 | 1));
        self.msix = true;
    }

    /// Deja al firmware avisando por línea (o MSI), como arranca.
    pub fn fuera_msix(&mut self) {
        if !self.unidad.es_src() {
            return;
        }
        self.cambiar_entrada(0x40, 0);
        self.cambiar_entrada(0, 0x80);
        self.reg.escribir32(src::IOAR0, src::INTERRUPCIONES_PMC);
        let m = self.reg.leer32(src::MASCARA);
        self.reg.escribir32(src::MASCARA, m & !(1 << 2));
        self.msix = false;
    }

    /// Deja pasar las interrupciones de operación.
    pub fn destapar(&self, productor: bool) {
        match self.unidad {
            Unidad::Rx | Unidad::Rkt => {
                self.reg.escribir8(rx::MASCARA, if productor { rx::MASCARA_PRODUCTOR } else { rx::MASCARA_MENSAJE });
            }
            _ => self.reg.escribir32(src::MASCARA, if self.msix { src::MASCARA_MSIX } else { src::MASCARA_LINEA }),
        }
    }
}
