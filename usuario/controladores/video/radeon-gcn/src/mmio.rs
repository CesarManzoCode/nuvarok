//! El acceso a los registros: el BAR de registros (BAR 2 en Southern Islands,
//! BAR 5 en los posteriores), la pareja índice/dato para los que no caben en él
//! y la pareja del bus interno del SMC.

use alloc::format;

use atom::Registros as RegistrosAtom;
use biblioteca::Aparato;
use biblioteca::interfaz::Cache;
use controlador::fallo::{Con, Fallo};
use controlador::pci::Registros;
use controlador::{Causa, espera};

use crate::chip::{Chip, Familia};

/// Índice y dato para llegar a un registro por su número.
const MM_INDEX: u32 = 0;
const MM_DATA: u32 = 1;
/// Índice del bus interno del SMC (el dato es el registro siguiente): en
/// Southern y Sea Islands, en las tarjetas Volcanic Islands y Polaris y en
/// sus gráficas integradas.
const SMC_INDICE: u32 = 0x80;
const SMC_INDICE_APARTE: u32 = 0x82;
const SMC_INDICE_VI: u32 = 0x1ac;
const SMC_INDICE_VI_INTEGRADA: u32 = 0x180;

/// Los registros de la gráfica.
pub struct Mmio {
    registros: Registros,
    smc: u32,
    /// Los timbres de las colas (BAR 2 de Sea Islands en adelante).
    timbres: Option<Registros>,
}

/// El BAR de registros según la familia.
pub fn bar_de_registros(familia: Familia) -> u32 {
    match familia {
        Familia::Si => 2,
        Familia::Ci | Familia::Vi => 5,
    }
}

impl Mmio {
    pub fn abrir(aparato: &Aparato, chip: Chip) -> Result<Mmio, Fallo> {
        let numero = bar_de_registros(chip.familia());
        let smc = match chip.familia() {
            Familia::Vi if chip.integrada() => SMC_INDICE_VI_INTEGRADA,
            Familia::Vi => SMC_INDICE_VI,
            Familia::Si | Familia::Ci => SMC_INDICE,
        };
        let (memoria, tamano) = aparato.bar(numero).con(&format!("AparatoBar({numero})"))?;
        let memoria = memoria
            .ok_or_else(|| Fallo::nuevo(Causa::NoSoportado, format!("el BAR {numero} de registros es de puertos de E/S")))?;
        let largo = usize::try_from(tamano).map_err(|_| Fallo::protocolo(format!("el BAR {numero} dice medir {tamano} bytes")))?;
        if largo < 0x4000 {
            return Err(Fallo::protocolo(format!("el BAR {numero} de registros mide {largo:#x} bytes")));
        }
        // Los registros no admiten combinar escrituras.
        memoria.cache(Cache::SinCache).con(&format!("MemoriaCache(BAR {numero})"))?;
        let timbres = if chip.familia() == Familia::Si { None } else { Mmio::abrir_timbres(aparato).ok() };
        Ok(Mmio { registros: Registros::de(memoria, largo)?, smc, timbres })
    }

    /// Sin ellos la gráfica anda igual, pero sin cola de cómputo.
    fn abrir_timbres(aparato: &Aparato) -> Result<Registros, Fallo> {
        let (memoria, tamano) = aparato.bar(2).con("AparatoBar(2)")?;
        let memoria = memoria.ok_or_else(|| Fallo::protocolo("el BAR 2 de timbres es de puertos de E/S"))?;
        let largo = usize::try_from(tamano).map_err(|_| Fallo::protocolo("el BAR 2 de timbres no cabe"))?;
        if largo < 4096 {
            return Err(Fallo::protocolo("el BAR 2 de timbres es demasiado chico"));
        }
        memoria.cache(Cache::SinCache).con("MemoriaCache(BAR 2)")?;
        Registros::de(memoria, largo)
    }

    pub fn hay_timbres(&self) -> bool {
        self.timbres.is_some()
    }

    /// Toca el timbre `numero` (de 32 bits). `false` si no hay timbres.
    pub fn timbre(&self, numero: u32, valor: u32) -> bool {
        let en = (numero as usize).saturating_mul(4);
        match &self.timbres {
            Some(t) if en.saturating_add(4) <= t.largo() => {
                t.escribir32(en, valor);
                true
            }
            _ => false,
        }
    }

    /// Si el registro está en el BAR, su desplazamiento en bytes.
    fn directo(&self, registro: u32) -> Option<usize> {
        let en = usize::try_from(registro).ok()?.checked_mul(4)?;
        (en.checked_add(4)? <= self.registros.largo()).then_some(en)
    }

    pub fn leer(&self, registro: u32) -> u32 {
        match self.directo(registro) {
            Some(en) => self.registros.leer32(en),
            None => {
                self.registros.escribir32(MM_INDEX as usize * 4, registro.wrapping_mul(4));
                self.registros.leer32(MM_DATA as usize * 4)
            }
        }
    }

    pub fn escribir(&self, registro: u32, valor: u32) {
        match self.directo(registro) {
            Some(en) => self.registros.escribir32(en, valor),
            None => {
                self.registros.escribir32(MM_INDEX as usize * 4, registro.wrapping_mul(4));
                self.registros.escribir32(MM_DATA as usize * 4, valor);
            }
        }
    }

    /// Quita los bits de `quitar` y pone los de `poner`.
    pub fn cambiar(&self, registro: u32, quitar: u32, poner: u32) {
        self.escribir(registro, self.leer(registro) & !quitar | poner);
    }

    /// Otra vista de los mismos registros para un hilo aparte. Entra al SMC por
    /// el par de índice número 1 (`SMC_IND_INDEX_1`), para no cruzarse con los
    /// accesos del principal.
    ///
    /// # Seguridad
    /// No puede usarse después de soltar `self`.
    pub unsafe fn vista_aparte(&self) -> Mmio {
        // SEGURIDAD: la ventana es entera y la vida la exige quien llama.
        let registros = unsafe { self.registros.parte(0, self.registros.largo()) };
        Mmio { registros, smc: SMC_INDICE_APARTE, timbres: None }
    }

    pub fn leer_smc(&self, indice: u32) -> u32 {
        self.escribir(self.smc, indice);
        self.leer(self.smc + 1)
    }

    pub fn escribir_smc(&self, indice: u32, valor: u32) {
        self.escribir(self.smc, indice);
        self.escribir(self.smc + 1, valor);
    }

    /// Espera a que los bits de `mascara` del registro valgan `esperado`.
    pub fn esperar(&self, que: &str, registro: u32, mascara: u32, esperado: u32, plazo_us: u64) -> Result<(), Fallo> {
        espera::bits(&format!("{que} (registro {registro:#06x})"), plazo_us, mascara, esperado, || self.leer(registro)).map(|_| ())
    }

    /// El aparato dejó de contestar (desenchufado o apagado): todo se lee en uno.
    pub fn ausente(&self, registro_vivo: u32) -> bool {
        self.leer(registro_vivo) == u32::MAX
    }
}

impl RegistrosAtom for Mmio {
    fn leer_absoluto(&self, palabra: u32) -> u32 {
        self.leer(palabra)
    }

    fn escribir_absoluto(&self, palabra: u32, valor: u32) {
        self.escribir(palabra, valor);
    }

    fn pausa_us(&self, us: u64) {
        espera::pausa_us(us);
    }
}
