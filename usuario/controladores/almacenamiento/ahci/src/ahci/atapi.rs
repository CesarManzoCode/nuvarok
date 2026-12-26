//! Aparatos ATAPI: órdenes SCSI dentro de la orden PACKET. La unidad detiene el
//! puerto con cada `CHECK CONDITION`; se lo vuelve a arrancar sin tocar el
//! enlace y se le piden los datos de sentido.

use controlador::familias::almacenamiento::{ClaseFallo, FalloOrden};
use scsi::{Ejecutor, Resultado, Traslado, cdb, estado};

use super::*;

const LARGO_SENTIDO: usize = 18;

impl PuertoSata {
    pub(super) fn identificar_paquete(&mut self) -> Result<(), Fallo> {
        self.comp.mmio.modificar(self.base() + preg::CMD, 0, cmd::ATAPI);
        let tramo = self.tramo_bufer(ata::LARGO_IDENTIFICAR)?;
        let o = Orden {
            fis: ata::fis_sin_datos(ata::mas::orden::IDENTIFICAR_PAQUETE),
            escribir: false,
            prd: vec![(tramo.bus, ata::LARGO_IDENTIFICAR as u32)],
            lba: 0,
            sectores: 0,
            cdb: None,
        };
        self.orden_simple(o, LIMITE_IDENTIFICAR)?;
        let crudo = self.copiar_bufer(ata::LARGO_IDENTIFICAR)?;
        let id = ata::mas::interpretar_paquete(&crudo)
            .ok_or_else(|| Fallo::hardware(format!("{}: IDENTIFY PACKET DEVICE no sirve; primeros bytes {:02x?}", self.nombre(), &crudo[..32])))?;
        self.crudo = crudo;
        self.atapi = Some(id);
        Ok(())
    }

    pub fn atapi(&self) -> Option<&ata::mas::Atapi> {
        self.atapi.as_ref().filter(|_| self.motor.is_some())
    }

    /// Lo que hay al comienzo del búfer propio.
    pub(super) fn copiar_bufer(&self, largo: usize) -> Result<Vec<u8>, Fallo> {
        let origen = self.direccion_bufer()?;
        let mut b = vec![0u8; largo.min(BYTES_BUFER)];
        // SEGURIDAD: el búfer propio mide `BYTES_BUFER` y ninguna orden lo usa ahora.
        unsafe { ptr::copy_nonoverlapping(origen as *const u8, b.as_mut_ptr(), b.len()) };
        Ok(b)
    }

    pub(super) fn llenar_bufer(&self, datos: &[u8]) -> Result<(), Fallo> {
        if datos.len() > BYTES_BUFER {
            return Err(Fallo::nuevo(format!("{} bytes no caben en el búfer propio", datos.len()), Error::ArgumentoInvalido));
        }
        let destino = self.direccion_bufer()?;
        // SEGURIDAD: igual que al leerlo, y `datos` es otra memoria.
        unsafe { ptr::copy_nonoverlapping(datos.as_ptr(), destino as *mut u8, datos.len()) };
        fence(Ordering::SeqCst);
        Ok(())
    }

    /// La PRDT de los primeros `largo` bytes de `tramos`.
    pub(super) fn prd_de(&self, tramos: &[Tramo], largo: u64) -> Result<Vec<(u64, u32)>, Fallo> {
        if largo % 2 != 0 || largo > u64::from(u32::MAX) {
            return Err(Fallo::nuevo(format!("{}: {} bytes no sirven para una orden", self.nombre(), largo), Error::ArgumentoInvalido));
        }
        if !self.comp.s64a && tramos.iter().any(|t| t.bus.saturating_add(t.largo) > 1 << 32) {
            return Err(Fallo::nuevo(format!("{}: el controlador no admite direcciones de 64 bits y el búfer está sobre 4 GiB", self.nombre()), Error::NoSoportado));
        }
        let (prd, cubierto) = Self::armar_prd(tramos, 0, largo);
        if cubierto != largo {
            return Err(Fallo::nuevo(format!("{}: los tramos cubren {} bytes de {}", self.nombre(), cubierto, largo), Error::ArgumentoInvalido));
        }
        Ok(prd)
    }

    /// `paquete` sobre memoria del servicio.
    pub fn paquete_en(&mut self, cdb: &[u8], tramos: &[Tramo], largo: u64, escribir: bool, plazo_ms: u32) -> Result<Resultado, FalloOrden> {
        let prd = self.prd_de(tramos, largo)?;
        self.paquete(cdb, prd, escribir, plazo_ms)
    }

    /// Los bytes que movió la orden de la ranura 0 (`PRDBC`).
    fn movidos(&self) -> u32 {
        // SEGURIDAD: la cabecera de la ranura 0 está en el mapeo propio, alineada a 4.
        self.motor.as_ref().map_or(0, |m| unsafe { ptr::read_volatile((m.mapa.direccion + OFS_LISTA + 4) as *const u32) })
    }

    /// Vuelve a arrancar el puerto detenido por un error del aparato, sin
    /// reiniciar el enlace. `false` si hace falta más que eso.
    pub(super) fn soltar_error(&mut self) -> bool {
        let vistos = self.comp.pendiente[self.numero as usize].get();
        let solo_aparato = vistos & is::TFES != 0 && vistos & self.comp.fatales & !is::TFES == 0;
        if !solo_aparato || self.rd(preg::TFD) & (TFD_BSY | TFD_DRQ) != 0 || !self.detener(false) {
            return false;
        }
        self.limpiar_estados();
        self.arrancar();
        true
    }

    /// Manda `cdb` con los datos en `prd`. `Err` es que la unidad no contestó.
    fn paquete(&mut self, cdb: &[u8], prd: Vec<(u64, u32)>, escribir: bool, plazo_ms: u32) -> Result<Resultado, FalloOrden> {
        let id = self.atapi().ok_or_else(|| FalloOrden::nuevo(ClaseFallo::Ausente, "no hay una unidad ATAPI en condiciones"))?;
        let (con_dma, dmadir, cabe) = (id.dma, id.dmadir, id.largo_cdb);
        if cdb.len() > cabe {
            return Err(FalloOrden::nuevo(ClaseFallo::NoSoportado, format!("la unidad admite órdenes de {} bytes y esta es de {}", cabe, cdb.len())));
        }
        if self.caido {
            self.recuperar("el puerto estaba caído antes de la orden")?;
        }
        let mut entero = [0u8; 16];
        entero[..cdb.len()].copy_from_slice(cdb);
        let largo: u32 = prd.iter().fold(0, |n, p| n.saturating_add(p.1));
        // Muchas unidades se cuelgan con DMA que no es múltiplo de 16.
        let dma = con_dma && largo != 0 && largo % 16 == 0;
        let limite_pio = largo.clamp(2, 0xfffe) as u16;
        let o = Orden { fis: ata::mas::fis_paquete(dma, dmadir, !escribir, limite_pio), escribir, prd, lba: 0, sectores: 0, cdb: Some(entero) };
        let Err(detalle) = self.correr(core::slice::from_ref(&o), false, Duracion::desde_ms(u64::from(plazo_ms))) else {
            self.comandos += 1;
            return Ok(Resultado { estado: estado::BIEN, sentido: Vec::new(), resto: largo.saturating_sub(self.movidos()) });
        };
        let resto = largo.saturating_sub(self.movidos());
        if !self.soltar_error() {
            self.errores += 1;
            self.fallo_completo(detalle.clone());
            self.recuperar(&detalle)?;
            return Err(FalloOrden::nuevo(ClaseFallo::Aparato, detalle));
        }
        // Un CHECK CONDITION es una respuesta y no una falla del puerto.
        Ok(Resultado { estado: estado::REVISAR, sentido: self.pedir_sentido(), resto })
    }

    fn pedir_sentido(&mut self) -> Vec<u8> {
        // Va al final del búfer, que puede estar en uso por la orden que falló.
        let Ok(tramo) = self.tramo_bufer(BYTES_BUFER) else { return Vec::new() };
        let lugar = BYTES_BUFER - 512;
        let mut entero = [0u8; 16];
        let orden = cdb::pedir_sentido(false, LARGO_SENTIDO as u8);
        entero[..orden.len()].copy_from_slice(&orden);
        let o = Orden {
            fis: ata::mas::fis_paquete(false, false, true, LARGO_SENTIDO as u16),
            escribir: false,
            prd: vec![(tramo.bus + lugar as u64, LARGO_SENTIDO as u32)],
            lba: 0,
            sectores: 0,
            cdb: Some(entero),
        };
        if let Err(detalle) = self.correr(core::slice::from_ref(&o), false, LIMITE_IDENTIFICAR) {
            self.anotar(format!("no dio sus datos de sentido: {}", detalle));
            if !self.soltar_error() {
                let _ = self.recuperar(&detalle);
            }
            return Vec::new();
        }
        self.copiar_bufer(BYTES_BUFER).map(|b| b[lugar..lugar + LARGO_SENTIDO].to_vec()).unwrap_or_default()
    }
}

/// Las órdenes que se esperan van por el búfer propio.
impl Ejecutor for PuertoSata {
    fn ejecutar(&mut self, cdb: &[u8], datos: Traslado<'_>, plazo_ms: u32) -> Result<Resultado, FalloOrden> {
        let largo = match &datos {
            Traslado::Ninguno => 0,
            Traslado::Leer(b) => b.len(),
            Traslado::Escribir(b) => b.len(),
        };
        // Los últimos 512 bytes son del sentido.
        if largo > BYTES_BUFER - 512 {
            return Err(FalloOrden::nuevo(ClaseFallo::Argumento, format!("{} bytes no caben en el búfer propio", largo)));
        }
        // La PRDT va de a dos bytes.
        let prd = if largo == 0 { Vec::new() } else { vec![(self.tramo_bufer(largo)?.bus, largo.next_multiple_of(2) as u32)] };
        match datos {
            Traslado::Ninguno => self.paquete(cdb, prd, false, plazo_ms),
            Traslado::Escribir(b) => {
                self.llenar_bufer(b)?;
                self.paquete(cdb, prd, true, plazo_ms)
            }
            Traslado::Leer(b) => {
                let r = self.paquete(cdb, prd, false, plazo_ms)?;
                b.copy_from_slice(&self.copiar_bufer(b.len())?);
                Ok(r)
            }
        }
    }
}

impl From<Fallo> for FalloOrden {
    fn from(f: Fallo) -> FalloOrden {
        let clase = match f.error {
            Error::NoSoportado => ClaseFallo::NoSoportado,
            Error::FueraDeRango => ClaseFallo::FueraDeRango,
            Error::ArgumentoInvalido => ClaseFallo::Argumento,
            Error::EstadoIncorrecto => ClaseFallo::Ausente,
            _ => ClaseFallo::Aparato,
        };
        FalloOrden::nuevo(clase, format!("{}", f))
    }
}
