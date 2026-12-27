//! La interfaz CRB del TPM 2.0 (TCG PC Client Platform TPM Profile y la tabla
//! `TPM2` de la «ACPI Specification» del TCG): la orden se deja en un búfer de
//! memoria y se marca el inicio; hay firmware que además pide un `_DSM` para
//! empezar (fTPM).

use alloc::boxed::Box;
use alloc::format;
use alloc::vec::Vec;

use controlador::buses::acpi::{AparatoAcpi, Recurso, Valor};
use controlador::buses::concesion::Concesion;
use controlador::pci::Registros;
use controlador::{Causa, Fallo, espera};

use crate::{CABECERA, MAXIMO};

/// Métodos de arranque de la tabla `TPM2`.
pub const POR_ACPI: u32 = 2;
pub const BUFER: u32 = 7;
pub const BUFER_Y_ACPI: u32 = 8;

/// La parte de las localidades, antes del área de control.
const CABEZA: u64 = 0x40;
const ESTADO_LOCALIDAD: usize = 0x00;
const CONTROL_LOCALIDAD: usize = 0x08;
const ASIGNADA: u32 = 1 << 1;
const REGISTROS_VALIDOS: u32 = 1 << 7;
const PEDIR: u32 = 1;
const SOLTAR: u32 = 2;

/// El área de control.
const LARGO_CONTROL: u64 = 0x30;
const PEDIDO: usize = 0x00;
const ESTADO: usize = 0x04;
const CANCELAR: usize = 0x08;
const INICIO: usize = 0x0c;
const LARGO_ORDEN: usize = 0x18;
const ORDEN_BAJA: usize = 0x1c;
const ORDEN_ALTA: usize = 0x20;
const LARGO_RESPUESTA: usize = 0x24;
const RESPUESTA_BAJA: usize = 0x28;
const RESPUESTA_ALTA: usize = 0x2c;
const DESPIERTA: u32 = 1;
const A_DORMIR: u32 = 2;
const ERROR: u32 = 1;
const EMPEZAR: u32 = 1;

/// Plazos (ms).
const PLAZO_C: u64 = 200;

/// `6BBF6CAB-5463-4714-B7CD-F0203C0368D4`, en el orden de bytes del ACPI: el
/// `_DSM` de arranque, revisión 1, función 1.
const DSM_ARRANQUE: [u8; 16] = [0xab, 0x6c, 0xbf, 0x6b, 0x63, 0x54, 0x14, 0x47, 0xb7, 0xcd, 0xf0, 0x20, 0x3c, 0x03, 0x68, 0xd4];

pub struct Crb {
    acpi: Box<dyn AparatoAcpi>,
    metodo: u32,
    localidades: Option<Registros>,
    control: Registros,
    ordenes: Registros,
    respuestas: Registros,
}

/// Mapea `largo` bytes desde `base`, con las páginas enteras que los contienen.
pub fn mapear(concesion: &dyn Concesion, base: u64, largo: u64) -> Result<Registros, Fallo> {
    let mal = || Fallo::protocolo(format!("una zona imposible del TPM: {:#x} bytes en {:#x}", largo, base));
    let pagina = base & !0xfff;
    let hasta = base.checked_add(largo).and_then(|f| f.checked_next_multiple_of(0x1000)).ok_or_else(mal)?;
    let memoria = concesion.memoria(pagina, hasta - pagina)?;
    Registros::desde(memoria, (base - pagina) as usize, usize::try_from(largo).map_err(|_| mal())?)
}

fn esperar(r: &Registros, registro: usize, mascara: u32, valor: u32, plazo_ms: u64, que: &str) -> Result<(), Fallo> {
    espera::bits(que, plazo_ms.saturating_mul(1000), mascara, valor, || r.leer32(registro)).map(drop)
}

impl Crb {
    /// `control`: la dirección del área de control que dice `TPM2`.
    pub fn nuevo(acpi: Box<dyn AparatoAcpi>, concesion: &dyn Concesion, control: u64, metodo: u32) -> Result<Crb, Fallo> {
        // Las localidades están si la región del aparato empieza 0x40 antes del
        // área de control; con arranque por el ACPI no se usan.
        let cabeza = control.checked_sub(CABEZA);
        let con_localidades = metodo == BUFER
            && acpi.recursos()?.iter().any(|r| matches!(r, Recurso::Memoria { base, .. } if Some(*base) == cabeza));
        let localidades = match cabeza {
            Some(b) if con_localidades => Some(mapear(concesion, b, CABEZA)?),
            _ => None,
        };
        let r = mapear(concesion, control, LARGO_CONTROL)?;
        if let Some(l) = &localidades {
            pedir_localidad(l)?;
        }
        // Con los registros del área de control puede hacer falta despertarlo.
        despertar(&r, metodo)?;
        let bufer = |bajo, alto, largo| {
            let base = u64::from(r.leer32(bajo)) | (u64::from(r.leer32(alto)) << 32);
            let n = u64::from(r.leer32(largo));
            if base == 0 || n < CABECERA as u64 || n > 0x1_0000 {
                return Err(Fallo::protocolo(format!("un búfer del TPM de {:#x} bytes en {:#x}", n, base)));
            }
            mapear(concesion, base, n)
        };
        let ordenes = bufer(ORDEN_BAJA, ORDEN_ALTA, LARGO_ORDEN)?;
        let respuestas = bufer(RESPUESTA_BAJA, RESPUESTA_ALTA, LARGO_RESPUESTA)?;
        let c = Crb { acpi, metodo, localidades, control: r, ordenes, respuestas };
        c.dormir_y_soltar()?;
        Ok(c)
    }

    /// Con todo en unos no hay nadie detrás de los registros.
    pub fn responde(&self) -> bool {
        self.control.leer32(ESTADO) != u32::MAX
    }

    fn arranque_acpi(&self) -> Result<(), Fallo> {
        if !matches!(self.metodo, POR_ACPI | BUFER_Y_ACPI) {
            return Ok(());
        }
        match self.acpi.dsm(DSM_ARRANQUE, 1, 1, Valor::Paquete(Vec::new())).map_err(|f| f.en("_DSM de arranque del TPM"))? {
            Valor::Entero(0) => Ok(()),
            otro => Err(Fallo::protocolo(format!("el _DSM de arranque del TPM devolvió {:?}", otro))),
        }
    }

    fn dormir_y_soltar(&self) -> Result<(), Fallo> {
        if tiene_reposo(self.metodo) {
            self.control.escribir32(PEDIDO, A_DORMIR);
            esperar(&self.control, PEDIDO, A_DORMIR, 0, PLAZO_C, "el TPM no pasó a reposo")?;
        }
        if let Some(l) = &self.localidades {
            l.escribir32(CONTROL_LOCALIDAD, SOLTAR);
            esperar(l, ESTADO_LOCALIDAD, ASIGNADA | REGISTROS_VALIDOS, REGISTROS_VALIDOS, PLAZO_C, "el TPM no soltó la localidad 0")?;
        }
        Ok(())
    }

    fn ejecutar(&self, orden: &[u8], duracion_ms: u64) -> Result<Vec<u8>, Fallo> {
        if orden.len() > self.ordenes.largo() {
            return Err(Fallo::nuevo(
                Causa::Argumento,
                format!("la orden mide {} bytes y el búfer del TPM {}", orden.len(), self.ordenes.largo()),
            ));
        }
        self.control.escribir32(CANCELAR, 0);
        for (i, trozo) in orden.chunks(4).enumerate() {
            match <[u8; 4]>::try_from(trozo) {
                Ok(p) => self.ordenes.escribir32(i * 4, u32::from_le_bytes(p)),
                Err(_) => trozo.iter().enumerate().for_each(|(k, b)| self.ordenes.escribir8(i * 4 + k, *b)),
            }
        }
        self.control.escribir32(INICIO, EMPEZAR);
        self.arranque_acpi()?;
        if let Err(f) = esperar(&self.control, INICIO, EMPEZAR, 0, duracion_ms, "el TPM no terminó la orden") {
            // Se cancela y se le da tiempo a dejarla.
            self.control.escribir32(CANCELAR, 1);
            let dejo = self.arranque_acpi().and_then(|()| esperar(&self.control, INICIO, EMPEZAR, 0, PLAZO_C, "tampoco la canceló"));
            self.control.escribir32(CANCELAR, 0);
            return Err(match dejo {
                Ok(()) => f,
                Err(x) => Fallo::nuevo(f.causa, format!("{}; {}", f.texto, x)),
            });
        }
        let estado = self.control.leer32(ESTADO);
        if estado & ERROR != 0 {
            return Err(Fallo::protocolo(format!("el TPM quedó en error (estado {:#010x})", estado)));
        }
        let mut r = alloc::vec![0u8; CABECERA];
        copiar(&self.respuestas, &mut r, 0);
        let largo = u32::from_be_bytes([r[2], r[3], r[4], r[5]]) as usize;
        if largo < CABECERA || largo > self.respuestas.largo().min(MAXIMO) {
            return Err(Fallo::protocolo(format!("la respuesta dice medir {} bytes", largo)));
        }
        r.resize(largo, 0);
        copiar(&self.respuestas, &mut r[CABECERA..], CABECERA);
        Ok(r)
    }

    pub fn transmitir(&self, orden: &[u8], duracion_ms: u64) -> Result<Vec<u8>, Fallo> {
        if let Some(l) = &self.localidades {
            pedir_localidad(l)?;
        }
        let r = despertar(&self.control, self.metodo).and_then(|()| self.ejecutar(orden, duracion_ms));
        let limpio = self.dormir_y_soltar();
        match (r, limpio) {
            (Ok(_), Err(f)) => Err(f),
            (r, _) => r,
        }
    }
}

/// Con arranque por el ACPI no hay estados de reposo.
fn tiene_reposo(metodo: u32) -> bool {
    !matches!(metodo, POR_ACPI | BUFER_Y_ACPI)
}

fn despertar(control: &Registros, metodo: u32) -> Result<(), Fallo> {
    if tiene_reposo(metodo) {
        control.escribir32(PEDIDO, DESPIERTA);
        esperar(control, PEDIDO, DESPIERTA, 0, PLAZO_C, "el TPM no salió del reposo")?;
    }
    Ok(())
}

fn pedir_localidad(l: &Registros) -> Result<(), Fallo> {
    l.escribir32(CONTROL_LOCALIDAD, PEDIR);
    let listo = ASIGNADA | REGISTROS_VALIDOS;
    esperar(l, ESTADO_LOCALIDAD, listo, listo, PLAZO_C, "el TPM no entregó la localidad 0")
}

/// Lee del búfer byte a byte: puede no empezar alineado.
fn copiar(r: &Registros, destino: &mut [u8], desde: usize) {
    for (i, b) in destino.iter_mut().enumerate() {
        *b = r.leer8(desde + i);
    }
}
