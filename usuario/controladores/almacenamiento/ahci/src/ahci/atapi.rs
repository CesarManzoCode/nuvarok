//! Aparatos ATAPI: órdenes SCSI dentro de la orden PACKET. La unidad detiene el
//! puerto con cada `CHECK CONDITION`; se lo vuelve a arrancar sin tocar el
//! enlace y se le piden los datos de sentido.
//!
//! Una orden puede durar minutos (buscar en un disco dañado, borrar uno
//! regrabable). Para que los demás puertos no la esperen, este se cede a otro
//! hilo mientras la hace: allí no pide interrupciones, porque las del
//! controlador las espera el hilo de los discos, y se le puede cortar.

use controlador::familias::almacenamiento::{ClaseFallo, FalloOrden};
use scsi::{Ejecutor, Resultado, Traslado, cdb, estado};

use super::*;

const LARGO_SENTIDO: usize = 18;

/// Entre dos miradas a una orden en otro hilo: al principio, seguido.
const PASOS: [(Duracion, Duracion); 3] = [
    (Duracion::desde_ms(20), Duracion::desde_us(500)),
    (Duracion::desde_ms(500), Duracion::desde_ms(2)),
    (Duracion::desde_s(5), Duracion::desde_ms(10)),
];
const PASO_LARGO: Duracion = Duracion::desde_ms(25);

impl Controlador {
    /// Saca el puerto de una unidad para trabajar con él en otro hilo. Detrás de
    /// un multiplicador no: lo comparte con los demás.
    pub fn ceder(&mut self, unidad: u32, corte: &Corte) -> Option<PuertoSata> {
        let i = self.puertos.iter().position(|p| p.unidad == unidad && p.pmp.is_none())?;
        let mut p = self.puertos.remove(i);
        self.cedidos.push(p.numero);
        p.corte = Some(corte.clone());
        p.wr(preg::IE, 0);
        Some(p)
    }

    pub fn recobrar(&mut self, mut p: PuertoSata) {
        p.corte = None;
        if p.motor.is_some() {
            self.comp.atender_puerto(p.numero as usize);
            p.wr(preg::IE, is::ACTIVOS);
        }
        self.cedidos.retain(|n| *n != p.numero);
        self.puertos.push(p);
    }
}

impl PuertoSata {
    pub(super) fn termina(&self) -> bool {
        self.corte.as_ref().is_some_and(|c| c.termina())
    }

    /// Recoge lo que avisó el controlador; en otro hilo, solo lo de este puerto.
    pub(super) fn atender(&self) {
        match self.corte {
            Some(_) => self.comp.atender_puerto(self.numero as usize),
            None => self.comp.atender_is(),
        }
    }

    /// Espera un poco a la orden en curso, que empezó en `inicio`. `Err`: hay que
    /// dejarla.
    pub(super) fn esperar_algo(&self, inicio: Instante) -> Result<(), String> {
        let Some(corte) = &self.corte else {
            self.comp.esperar_aviso();
            return Ok(());
        };
        if corte.corta() {
            return Err(String::from("se dejó de esperar la orden"));
        }
        if self.rd(preg::SSTS) & 0xF == 0 {
            return Err(format!("se perdió el enlace con la orden en curso: {}", self.detalle_registros()));
        }
        let va = inicio.transcurrido();
        pausa(PASOS.iter().find(|(hasta, _)| va < *hasta).map_or(PASO_LARGO, |(_, paso)| *paso));
        Ok(())
    }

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
        let vistos = self.comp.pendiente[self.numero as usize].load(Ordering::SeqCst);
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
        let corte = self.corte.clone().unwrap_or_default();
        let fin = corte.durante(|| self.correr(core::slice::from_ref(&o), false, Duracion::desde_ms(u64::from(plazo_ms))));
        let Err(detalle) = fin else {
            self.comandos += 1;
            return Ok(Resultado { estado: estado::BIEN, sentido: Vec::new(), resto: largo.saturating_sub(self.movidos()) });
        };
        let resto = largo.saturating_sub(self.movidos());
        if !self.soltar_error() {
            if corte.pedido() || corte.termina() {
                // El aparato sigue con ella: solo un reinicio lo saca de ahí.
                self.recuperar(&detalle)?;
                return Err(FalloOrden::nuevo(ClaseFallo::Cancelada, detalle));
            }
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
