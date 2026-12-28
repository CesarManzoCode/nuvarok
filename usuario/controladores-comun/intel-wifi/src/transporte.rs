//! El camino hasta el firmware: qué chip hay y todo lo que lo mueve. Las partes
//! están en `acceso`, `energia`, `interrupcion`, `recibir`, `colas`, `ordenes`
//! y `arranque`.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::interfaz::ModoInterrupcion;
use controlador::pci::{Coherente, Dma, Registros, Vectores};
use controlador::{Avisos, Fallo};

use crate::arranque::Contexto;
use crate::chip::{Familia, Mac};
use crate::colas::{Cola, Paginas};
use crate::interrupcion::{Causas, Mascara};
use crate::ordenes::ColaOrdenes;
use crate::recibir::{AnilloRx, Paq};
use crate::reg::*;
use crate::volcado::Tablas;

/// Cómo se identifica el chip.
#[derive(Clone, Copy, Debug, Default)]
pub struct Identidad {
    /// `HW_REV`: tipo en los bits 4 a 19 y paso en los de abajo.
    pub revision: u32,
    /// El paso del MAC: 0 es A.
    pub paso: u8,
    /// `HW_RF_ID`: la radio.
    pub radio: u32,
    pub cnv: u32,
}

impl Identidad {
    pub fn tipo_mac(&self) -> u16 {
        (self.revision >> 4) as u16
    }

    pub fn tipo_radio(&self) -> u16 {
        (self.radio >> 12 & 0xfff) as u16
    }

    pub fn paso_radio(&self) -> u8 {
        (self.radio >> 8 & 0xf) as u8
    }

    /// Trabaja en dos bandas a la vez.
    pub fn doble(&self) -> bool {
        self.radio >> 28 & 1 == 1
    }
}

/// Lo que cada módulo dice de su firmware antes de cargarlo.
#[derive(Clone, Copy, Debug)]
pub struct Trato {
    pub cola_ordenes: usize,
    /// Por qué canal del FH salen las órdenes (primera generación).
    pub fifo_ordenes: u8,
    /// Las órdenes llevan la cabecera de 8 bytes.
    pub cabecera_ancha: bool,
    /// El firmware contesta a un pedido de reinicio antes de callarse.
    pub saluda_reinicio: bool,
    /// El planificador arranca apagado y la cola de órdenes lo activa.
    pub activa_planificador: bool,
    /// El PNVM se entrega en trozos sueltos.
    pub pnvm_en_trozos: bool,
}

pub struct Transporte {
    pub mac: Mac,
    pub id: Identidad,
    pub trato: Trato,
    /// El chip dejó de contestar en el bus.
    pub ausente: bool,
    /// El firmware falló y hay que volver a cargarlo.
    pub caido: bool,
    /// El chip pidió reiniciar también la parte que comparte con el Bluetooth.
    pub reinicio_total: bool,
    /// Renglones para el diario, que el módulo recoge.
    pub notas: Vec<String>,
    pub(crate) aparato: Aparato,
    pub(crate) r: Registros,
    pub(crate) dma: Dma,
    pub(crate) vectores: Vectores,
    pub(crate) mascara: Mascara,
    pub(crate) vistas: Causas,
    /// Cuántos pidieron tener despierto al chip.
    pub(crate) tomas: u32,
    pub(crate) encendido: bool,
    pub(crate) firmware_vivo: bool,
    pub(crate) rx: AnilloRx,
    pub(crate) recibidos: VecDeque<Paq>,
    pub(crate) ordenes: Option<ColaOrdenes>,
    pub(crate) colas: BTreeMap<usize, Cola>,
    pub(crate) paginas: Paginas,
    pub(crate) contexto: Option<Contexto>,
    /// Lo que el firmware sigue leyendo de la memoria mientras vive.
    pub(crate) paginado: Vec<Coherente>,
    pub(crate) tabla_bytes: Option<Coherente>,
    pub(crate) tibio: Option<Coherente>,
    pub(crate) scd: u32,
    /// Dónde deja escritos sus errores el firmware que corre.
    pub tablas: Tablas,
}

impl Transporte {
    /// Toma el aparato, lo despierta y averigua qué chip y qué radio tiene. El
    /// aviso `aviso` queda atado a su interrupción.
    pub fn nuevo(aparato: Aparato, avisos: &Avisos, aviso: u32, mac: Mac, trato: Trato) -> Result<Transporte, Fallo> {
        aparato.bus_maestro(true).map_err(|e| Fallo::sistema("habilitar el bus", e))?;
        // PCI_CFG_RETRY_TIMEOUT: con reintentos el chip estorba el ahorro del bus.
        let _ = aparato.config_escribir(0x41, 1, 0);
        let r = Registros::bar(&aparato, 0, 0x2000)?;
        if r.ausente(HW_REV) {
            return Err(Fallo::ausente("leer la revisión del chip"));
        }
        let msix = mac.rfh() && r.largo() >= 0x2900;
        let vectores = if msix {
            Vectores::pedir(&aparato, avisos, aviso, 1, 1)?
        } else {
            Vectores::pedir_de(&aparato, avisos, aviso, 1, 1, &[ModoInterrupcion::Msi, ModoInterrupcion::Linea])?
        };
        // El TFD de la primera generación lleva 36 bits de dirección; el anillo
        // de recepción de antes de 9000, también.
        let dma = Dma::nuevo(&aparato, if mac.gen2() { 64 } else { 36 })?;
        let rx = AnilloRx::nuevo(&dma, &mac)?;
        let mut t = Transporte {
            mac,
            id: Identidad { revision: r.leer32(HW_REV), ..Identidad::default() },
            trato,
            ausente: false,
            caido: false,
            reinicio_total: false,
            notas: Vec::new(),
            aparato,
            r,
            dma,
            vectores,
            mascara: Mascara::Nada,
            vistas: Causas::default(),
            tomas: 0,
            encendido: false,
            firmware_vivo: false,
            rx,
            recibidos: VecDeque::new(),
            ordenes: None,
            colas: BTreeMap::new(),
            paginas: Paginas::default(),
            contexto: None,
            paginado: Vec::new(),
            tabla_bytes: None,
            tibio: None,
            scd: 0,
            tablas: Tablas::default(),
        };
        t.identificar()?;
        Ok(t)
    }

    pub fn aparato(&self) -> &Aparato {
        &self.aparato
    }

    pub fn dma(&self) -> &Dma {
        &self.dma
    }

    pub fn registros(&self) -> &Registros {
        &self.r
    }

    pub fn modo_interrupcion(&self) -> &'static str {
        self.vectores.nombre()
    }

    pub fn nota(&mut self, texto: String) {
        if self.notas.len() < 256 {
            self.notas.push(texto);
        }
    }

    /// Pone `ausente` si el chip ya no está en el bus.
    pub fn comprobar_presencia(&mut self) -> Result<(), Fallo> {
        if self.ausente || self.r.ausente(GP_CNTRL) {
            self.ausente = true;
            return Err(Fallo::ausente("wifi Intel"));
        }
        Ok(())
    }

    fn identificar(&mut self) -> Result<(), Fallo> {
        self.id.paso = if self.mac.familia >= Familia::S8000 { self.id.revision & 0xf } else { self.id.revision >> 2 & 3 } as u8;
        // Que no se deje tomar no impide saber qué es: lo dirá el encendido.
        if let Err(f) = self.tomar_de_la_empresa() {
            self.nota(f.texto);
        } else {
            self.activar()?;
            if self.mac.familia >= Familia::S9000 {
                self.leer_radio()?;
            }
        }
        self.id.radio = if self.id.radio == 0 { self.r.leer32(HW_RF_ID) } else { self.id.radio };
        Ok(())
    }

    /// Con la OTP en blanco `HW_RF_ID` vale cero: se deduce de la propia radio.
    fn leer_radio(&mut self) -> Result<(), Fallo> {
        let nueva = self.mac.familia >= Familia::Ax210;
        let (crf, wfpm) = self.con_nic(|t| {
            if t.mac.familia >= Familia::Sc {
                if t.umac(WFPM_4PHS_REQ) & WFPM_4PHS_CNVR_TOP == 0 {
                    return (0, 0);
                }
                controlador::espera::hasta(50_000, || t.umac(WFPM_4PHS_ACK) & WFPM_4PHS_CNVR_TOP != 0);
            }
            let control = t.umac(WFPM_CTRL);
            t.poner_umac(WFPM_CTRL, control | WFPM_AUX_OWNER);
            let crf = t.prph(if nueva { SD_REG_VER_AX210 } else { SD_REG_VER });
            t.id.cnv = t.prph(CNVI_AUX_CHIP);
            (crf, t.umac(WFPM_OTP_CFG1))
        })?;
        // En BZ el paso del MAC no está en la revisión.
        match self.id.tipo_mac() {
            0x4b => self.id.paso = 1,
            0x46 => {
                self.id.paso = (self.id.cnv >> 24 & 0xf) as u8;
                if self.id.cnv & 0xfff == 0x930 && self.id.paso == 0 {
                    self.id.paso = 1;
                }
            }
            _ => {}
        }
        if matches!(self.id.tipo_mac(), 0x46 | 0x4b) {
            self.id.revision |= u32::from(self.id.paso);
        }

        let radio = self.r.leer32(HW_RF_ID);
        if radio >> 12 & 0xfff != 0 {
            self.id.radio = radio;
            return Ok(());
        }
        let tipo: u32 = match crf & 0xfff {
            0x201 => 0x108,
            0x202 => 0x105,
            0x501 => 0x10c,
            0x503 | 0x504 => 0x10a,
            0x410 => 0x10d,
            0x910 => 0x112,
            0xa10 => 0x113,
            0xa30 => 0x114,
            otro => return Err(Fallo::no_soportado(&format!("la radio {:#x} del chip {:#x} (sin identificar en su OTP)", otro, self.id.revision))),
        };
        let doble = wfpm >> 4 & 1 == 1 || crf >> 19 & 1 == 1;
        self.id.radio = tipo << 12 | (crf >> 24 & 0xf) << 8 | u32::from(doble) << 28;
        Ok(())
    }

    /// El identificador del subsistema PCI.
    pub fn subsistema(&self) -> u16 {
        self.aparato.config_leer(0x2e, 2).unwrap_or(0) as u16
    }
}
