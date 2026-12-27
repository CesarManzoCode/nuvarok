//! El chip por PCIe: carga del firmware por el timbre, tres anillos en la
//! memoria del equipo (envío, recepción y avisos), un búfer para la respuesta
//! de cada orden y los registros del BAR 2.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::interfaz::ModoInterrupcion;

use controlador::familias::wifi::ErrorTx;
use controlador::modulo::Diario;
use controlador::pci::dma::{publicar, recoger};
use controlador::pci::{Coherente, Dma, Registros, Vectores};
use controlador::{Avisos, Causa, Fallo, Firmware, espera};

use crate::hc;
use crate::transporte::{AVISO_PENDIENTE, CLASE_DATOS, CLASE_ORDEN, Recogido, Transporte, con_cabecera};

// Registros comunes del BAR 2.
const INT_CPU: usize = 0xC18;
const ESTADO_INT_CPU: usize = 0xC1C;
const ESTADO_INT: usize = 0xC30;
const MASCARA_INT: usize = 0xC34;
const MASCARA_ESTADO_INT: usize = 0xC3C;

// Registros de paso (`SCRATCH_0` a `SCRATCH_13`).
const ORDEN_BAJA: usize = 0xC10;
const ORDEN_ALTA: usize = 0xC14;
const ORDEN_LARGO: usize = 0xC40;
const ESTADO_FIRMWARE: usize = 0xC44;
const RESPUESTA_BAJA: usize = 0xCD0;
const RESPUESTA_ALTA: usize = 0xCD4;
const AVISOS_LEIDO: usize = 0xCE8;
const AVISOS_ESCRITO: usize = 0xCEC;
const EQUIPO_LISTO: usize = 0xCF0;
const HUBO_FLR: usize = 0xCF4;

// Lo que se le toca al chip en `INT_CPU`.
const TOCA_DATOS: u32 = 1 << 0;
const TOCA_TIMBRE: u32 = 1 << 1;
const TOCA_SUENO_HECHO: u32 = 1 << 2;

// Causas de sus interrupciones.
const INT_ENVIADO: u32 = 1;
const INT_RECIBIDO: u32 = 2;
const INT_RESPUESTA: u32 = 4;
const INT_AVISO: u32 = 8;
const INTERRUPCIONES: u32 = 0x0F;

const FIRMWARE_LISTO: u32 = 0xFEDC_BA00;
const MARCA_FLR: u32 = 0xFEDC_BABA;
const GALLETA_DESPIERTO: u32 = 0xAA55_AA55;
const RANURAS: usize = 32;
const RANURAS_AVISOS: usize = 8;
const BUFER_ENVIO: usize = 2048;
const BUFER_RECEPCION: usize = 4096;
const BUFER_AVISO: usize = 2048;
const BUFER_ORDEN: usize = 4096;
/// Lo más largo que pide la ROM de una vez y su múltiplo.
const TRAMO_MAXIMO: usize = 2312;
const BLOQUE_FIRMWARE: usize = 256;
/// Banderas de un descriptor: primero y último.
const ENTERO: u16 = 3;
const VUELTA_AVISOS: u32 = 1 << 7;
const INDICE_AVISOS: u32 = 0x0F;

/// Dónde van los punteros de los anillos y cómo se cuentan.
struct Mapa {
    envio_leido: usize,
    envio_escrito: usize,
    recepcion_leido: usize,
    recepcion_escrito: usize,
    /// Bits que el índice de envío va corrido y lo que se le suma por trama.
    corrido: u32,
    paso: u32,
    envio_indice: u32,
    envio_entero: u32,
    envio_vuelta: u32,
    recepcion_indice: u32,
    recepcion_entero: u32,
    recepcion_vuelta: u32,
    /// Descriptores «pfu» (8897 y 8997); el 8766 usa los sencillos.
    pfu: bool,
    registros: usize,
}

const MAPA_8766: Mapa = Mapa {
    envio_leido: 0xCD8,
    envio_escrito: 0xCDC,
    recepcion_leido: 0xCE0,
    recepcion_escrito: 0xCE4,
    corrido: 0,
    paso: 1,
    envio_indice: 0x3F,
    envio_entero: 0xBF,
    envio_vuelta: 1 << 7,
    recepcion_indice: 0x3F,
    recepcion_entero: 0xBF,
    recepcion_vuelta: 1 << 7,
    pfu: false,
    registros: 0x1000,
};

const MAPA_8897: Mapa = Mapa {
    envio_leido: 0xC08C,
    envio_escrito: 0xC05C,
    recepcion_leido: 0xC05C,
    recepcion_escrito: 0xC08C,
    corrido: 16,
    paso: 1 << 16,
    envio_indice: 0x03FF_0000,
    envio_entero: 0x07FF_0000,
    envio_vuelta: 1 << 26,
    recepcion_indice: 0x3FF,
    recepcion_entero: 0x7FF,
    recepcion_vuelta: 1 << 10,
    pfu: true,
    registros: 0xC200,
};

const MAPA_8997: Mapa = Mapa {
    envio_leido: 0xC1A4,
    envio_escrito: 0xC174,
    recepcion_leido: 0xC174,
    recepcion_escrito: 0xC1A4,
    corrido: 16,
    paso: 1 << 16,
    envio_indice: 0x0FFF_0000,
    envio_entero: 0x1FFF_0000,
    envio_vuelta: 1 << 28,
    recepcion_indice: 0xFFF,
    recepcion_entero: 0x1FFF,
    recepcion_vuelta: 1 << 12,
    pfu: true,
    registros: 0xC200,
};

/// Los anillos y sus búferes. Se hacen una vez y se reinician al recargar.
struct Memorias {
    envio: Coherente,
    recepcion: Coherente,
    avisos: Coherente,
    enviados: Coherente,
    recibidos: Coherente,
    avisados: Coherente,
    orden: Coherente,
    respuesta: Coherente,
    /// Donde el 8766 dice si está despierto.
    galleta: Coherente,
}

pub struct Pcie {
    aparato: Aparato,
    regs: Registros,
    irq: Vectores,
    avisos: Avisos,
    firmware: Firmware,
    chip: u64,
    mapa: &'static Mapa,
    archivo: &'static str,
    m: Memorias,
    envio_escrito: u32,
    envio_leido: u32,
    recepcion_leido: u32,
    avisos_leido: u32,
    /// La marca de la trama que ocupa cada ranura de envío.
    marcas: [u32; RANURAS],
    lleno: bool,
    detenido: bool,
    /// Informes de envío recogidos fuera de una atención.
    retenido: Recogido,
    /// La próxima respuesta es a la confirmación de sueño.
    confirmando: bool,
}

/// Dónde empieza la parte de Wi-Fi de una imagen combinada: tras un reinicio de
/// función solo esa se puede volver a cargar.
fn parte_wifi(imagen: &[u8]) -> Result<usize, Fallo> {
    let mal = || Fallo::protocolo("no se halla la parte de Wi-Fi en la imagen combinada");
    let mut donde = 0usize;
    let (mut hubo_otra, mut hubo_siete) = (false, false);
    loop {
        let cabecera = imagen.get(donde..donde.saturating_add(16)).ok_or_else(mal)?;
        let (clase, largo) = (hc::le32(cabecera, 0), hc::le32(cabecera, 8) as usize);
        donde += 16;
        match clase {
            // Ya es solo de Wi-Fi.
            1 if !hubo_otra => return Ok(0),
            1 if !hubo_siete => return Err(mal()),
            1 | 5 => donde = donde.checked_add(largo).ok_or_else(mal)?,
            6 => {
                donde = donde.checked_add(largo).ok_or_else(mal)?;
                return if donde < imagen.len() { Ok(donde) } else { Err(mal()) };
            }
            7 => hubo_siete = true,
            _ => return Err(mal()),
        }
        hubo_otra = true;
    }
}

impl Pcie {
    pub fn nuevo(aparato: Aparato, chip: u64, avisos: Avisos, firmware: Firmware, diario: &mut Diario) -> Result<Pcie, Fallo> {
        let mapa = match chip {
            8766 => &MAPA_8766,
            8897 => &MAPA_8897,
            _ => &MAPA_8997,
        };
        let regs = Registros::bar(&aparato, 2, mapa.registros)?;
        let dma = Dma::nuevo(&aparato, 64)?;
        aparato.bus_maestro(true).map_err(|e| Fallo::sistema("activar el bus maestro", e))?;
        // Con MSI-X el chip da un vector por causa: se usa MSI, que las junta.
        let irq = Vectores::pedir_de(&aparato, &avisos, 1, 1, 1, &[ModoInterrupcion::Msi, ModoInterrupcion::Linea])?;
        let m = Memorias {
            envio: dma.coherente(RANURAS * 20)?,
            recepcion: dma.coherente(RANURAS * 20)?,
            avisos: dma.coherente(RANURAS_AVISOS * 12)?,
            enviados: dma.coherente(RANURAS * BUFER_ENVIO)?,
            recibidos: dma.coherente(RANURAS * BUFER_RECEPCION)?,
            avisados: dma.coherente(RANURAS_AVISOS * BUFER_AVISO)?,
            orden: dma.coherente(BUFER_ORDEN)?,
            respuesta: dma.coherente(BUFER_ORDEN)?,
            galleta: dma.coherente(4)?,
        };
        let mut p = Pcie {
            aparato,
            regs,
            irq,
            avisos,
            firmware,
            chip,
            mapa,
            archivo: "",
            m,
            envio_escrito: 0,
            envio_leido: 0,
            recepcion_leido: 0,
            avisos_leido: 0,
            marcas: [0; RANURAS],
            lleno: false,
            detenido: false,
            retenido: Recogido::default(),
            confirmando: false,
        };
        // Un firmware que quedó corriendo no sabe de estos anillos.
        if p.regs.leer32(ESTADO_FIRMWARE) == FIRMWARE_LISTO
            && let Err(e) = p.aparato.reiniciar()
        {
            diario.anotar(format!("el firmware ya corría y no se pudo reiniciar la función ({e:?})"));
        }
        p.archivo = p.elegir_firmware();
        p.cargar(diario)?;
        Ok(p)
    }

    /// El archivo según el chip y su revisión, que se lee de sus registros.
    fn elegir_firmware(&self) -> &'static str {
        match self.chip {
            8766 => "mrvl/pcie8766_uapsta.bin",
            8897 => {
                self.regs.escribir32(0x0C58, 0x80C0_0000);
                if self.regs.leer32(0x0C58) & 0xFF00 == 0x1100 {
                    "mrvl/pcie8897_uapsta_a0.bin"
                } else {
                    "mrvl/pcie8897_uapsta.bin"
                }
            }
            _ => {
                let revision = self.regs.leer32(0x0008) & 0xFF;
                let version = self.regs.leer32(0x0CD0) & 0x07;
                let magia = self.regs.leer32(0x0CD4) & 0xFF;
                if revision == 0x11 && magia == 0x24 && version == 3 {
                    "mrvl/pcieuart8997_combo_v4.bin"
                } else {
                    "mrvl/pcieusb8997_combo_v4.bin"
                }
            }
        }
    }

    // --- Arranque -----------------------------------------------------------------------------------

    fn cargar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        self.regs.escribir32(MASCARA_INT, 0);
        let estado = self.regs.leer32(ESTADO_FIRMWARE);
        if estado == u32::MAX {
            return Err(Fallo::ausente("la tarjeta Marvell"));
        }
        // Con algo ya escrito, otra función del chip lo está cargando.
        if estado == 0 {
            let imagen = self.firmware.leer(self.archivo)?;
            self.descargar(&imagen).map_err(|f| f.en(&format!("cargar {}", self.archivo)))?;
            diario.anotar(format!("firmware {} cargado ({} bytes)", self.archivo, imagen.len()));
        }
        self.regs.escribir32(MASCARA_ESTADO_INT, INTERRUPCIONES);
        self.regs.escribir32(EQUIPO_LISTO, FIRMWARE_LISTO);
        if !espera::hasta(15_000_000, || self.regs.leer32(ESTADO_FIRMWARE) == FIRMWARE_LISTO) {
            return Err(Fallo::nuevo(
                Causa::PlazoVencido,
                format!("el firmware no quedó listo (estado {:#010x})", self.regs.leer32(ESTADO_FIRMWARE)),
            ));
        }
        self.preparar_anillos();
        self.detenido = false;
        self.habilitar();
        Ok(())
    }

    /// La ROM pide la imagen por tramos, uno por cada toque del timbre.
    fn descargar(&mut self, imagen: &[u8]) -> Result<(), Fallo> {
        let mut donde = if self.regs.leer32(HUBO_FLR) == MARCA_FLR { parte_wifi(imagen)? } else { 0 };
        let (mut enviado, mut reintentos) = (0usize, 0);
        while donde < imagen.len() {
            let mut pide = 0;
            if !espera::hasta(20_000, || {
                pide = self.regs.leer32(ORDEN_LARGO) as usize;
                pide != 0
            }) {
                break;
            }
            if pide > TRAMO_MAXIMO {
                return Err(Fallo::protocolo(format!("la ROM pide un tramo de {pide} bytes en la posición {donde}")));
            }
            if pide & 1 != 0 {
                // Error de CRC: se le manda otra vez el último.
                reintentos += 1;
                if reintentos > 2 || enviado == 0 {
                    return Err(Fallo::protocolo(format!("la ROM no acepta el tramo anterior a la posición {donde}")));
                }
            } else {
                reintentos = 0;
                let largo = pide.min(imagen.len() - donde);
                let tramo = imagen.get(donde..donde + largo).ok_or_else(|| Fallo::protocolo("tramo fuera de la imagen"))?;
                enviado = largo.div_ceil(BLOQUE_FIRMWARE) * BLOQUE_FIRMWARE;
                self.m.orden.poner_cero(0, enviado);
                self.m.orden.copiar_a(0, tramo);
                donde += largo;
            }
            self.timbre(enviado);
            if !espera::hasta(100_000, || self.regs.leer32(ESTADO_INT_CPU) & TOCA_TIMBRE == 0) {
                return Err(Fallo::plazo("la descarga del firmware"));
            }
        }
        Ok(())
    }

    /// Anuncia `largo` bytes del búfer de órdenes.
    fn timbre(&mut self, largo: usize) {
        publicar();
        let bus = self.m.orden.bus();
        self.regs.escribir32(ORDEN_BAJA, bus as u32);
        self.regs.escribir32(ORDEN_ALTA, (bus >> 32) as u32);
        self.regs.escribir32(ORDEN_LARGO, largo as u32);
        self.regs.escribir32(INT_CPU, TOCA_TIMBRE);
    }

    fn descriptor(&self, anillo_de_envio: bool, ranura: usize, bus: u64, largo: u16) {
        let anillo = if anillo_de_envio { &self.m.envio } else { &self.m.recepcion };
        let mut d = [0u8; 20];
        if self.mapa.pfu {
            d[0..2].copy_from_slice(&ENTERO.to_le_bytes());
            d[4..6].copy_from_slice(&largo.to_le_bytes());
            d[6..8].copy_from_slice(&largo.to_le_bytes());
            d[8..16].copy_from_slice(&bus.to_le_bytes());
            anillo.copiar_a(ranura * 20, &d);
        } else {
            d[0..8].copy_from_slice(&bus.to_le_bytes());
            d[8..10].copy_from_slice(&largo.to_le_bytes());
            if anillo_de_envio {
                d[10..12].copy_from_slice(&ENTERO.to_le_bytes());
            }
            anillo.copiar_a(ranura * 12, &d[..12]);
        }
    }

    fn descriptor_de_aviso(&self, ranura: usize) {
        let mut d = [0u8; 12];
        d[0..8].copy_from_slice(&self.m.avisados.bus_en(ranura * BUFER_AVISO).to_le_bytes());
        d[8..10].copy_from_slice(&(BUFER_AVISO as u16).to_le_bytes());
        self.m.avisos.copiar_a(ranura * 12, &d);
    }

    fn preparar_anillos(&mut self) {
        self.m.envio.poner_cero(0, RANURAS * 20);
        self.m.recepcion.poner_cero(0, RANURAS * 20);
        for i in 0..RANURAS {
            self.descriptor(false, i, self.m.recibidos.bus_en(i * BUFER_RECEPCION), BUFER_RECEPCION as u16);
        }
        for i in 0..RANURAS_AVISOS {
            self.descriptor_de_aviso(i);
        }
        self.m.galleta.copiar_a(0, &GALLETA_DESPIERTO.to_le_bytes());
        self.m.respuesta.poner_cero(0, 8);
        self.envio_escrito = 0;
        // Vacío: en los sencillos, mismo índice y distinta vuelta.
        self.envio_leido = if self.mapa.pfu { 0 } else { self.mapa.envio_vuelta };
        self.recepcion_leido = self.mapa.recepcion_vuelta;
        self.avisos_leido = VUELTA_AVISOS;
        self.marcas = [0; RANURAS];
        self.lleno = false;
        publicar();
        self.publicar_leido();
    }

    fn publicar_leido(&self) {
        let valor = self.recepcion_leido | (self.envio_escrito & self.mapa.envio_entero);
        self.regs.escribir32(self.mapa.recepcion_leido, valor);
    }

    fn habilitar(&self) {
        self.regs.escribir32(MASCARA_INT, INTERRUPCIONES);
    }

    // --- Anillos ------------------------------------------------------------------------------------

    fn avanzar_envio(&self, p: u32) -> u32 {
        let p = p.wrapping_add(self.mapa.paso);
        if p & self.mapa.envio_indice == (RANURAS as u32) << self.mapa.corrido {
            (p & self.mapa.envio_vuelta) ^ self.mapa.envio_vuelta
        } else {
            p
        }
    }

    fn envio_lleno(&self) -> bool {
        let m = self.mapa;
        let mismo_indice = self.envio_escrito & m.envio_indice == self.envio_leido & m.envio_indice;
        let misma_vuelta = self.envio_escrito & m.envio_vuelta == self.envio_leido & m.envio_vuelta;
        // En los «pfu» lleno es distinta vuelta; en los sencillos, la misma.
        mismo_indice && misma_vuelta != m.pfu
    }

    /// Libera las ranuras que el chip ya leyó.
    fn completar_envios(&mut self, salida: &mut Recogido) {
        let hecho = self.regs.leer32(self.mapa.envio_leido);
        if hecho == u32::MAX {
            return;
        }
        let m = self.mapa;
        let distinto = |a: u32| a & (m.envio_indice | m.envio_vuelta) != hecho & (m.envio_indice | m.envio_vuelta);
        for _ in 0..RANURAS {
            if !distinto(self.envio_leido) {
                break;
            }
            let i = ((self.envio_leido & m.envio_indice) >> m.corrido) as usize;
            if let Some(marca) = self.marcas.get_mut(i) {
                let marca = core::mem::take(marca);
                if marca != 0 {
                    salida.enviadas.push((marca, true));
                }
            }
            self.envio_leido = self.avanzar_envio(self.envio_leido);
        }
        if self.lleno && !self.envio_lleno() {
            self.lleno = false;
            salida.hay_lugar = true;
        }
    }

    /// Lo que hay en un búfer tras su cabecera de largo y clase.
    fn contenido(bloque: &Coherente, donde: usize, cabe: usize) -> Option<Vec<u8>> {
        let mut largo = [0u8; 2];
        bloque.copiar_de(donde, &mut largo);
        let largo = usize::from(u16::from_le_bytes(largo));
        if largo <= 4 || largo > cabe {
            return None;
        }
        let mut v = vec![0; largo - 4];
        bloque.copiar_de(donde + 4, &mut v);
        Some(v)
    }

    fn recibir(&mut self, salida: &mut Recogido) {
        let m = self.mapa;
        for _ in 0..2 * RANURAS {
            let escrito = self.regs.leer32(m.recepcion_escrito);
            if escrito == u32::MAX {
                return;
            }
            let mismo_indice = escrito & m.recepcion_indice == self.recepcion_leido & m.recepcion_indice;
            let misma_vuelta = escrito & m.recepcion_vuelta == self.recepcion_leido & m.recepcion_vuelta;
            if mismo_indice && !misma_vuelta {
                return;
            }
            let i = (self.recepcion_leido & m.recepcion_indice) as usize;
            if i >= RANURAS {
                salida.caido = Some(String::from("el puntero de recepción se salió de su anillo"));
                return;
            }
            recoger();
            match Pcie::contenido(&self.m.recibidos, i * BUFER_RECEPCION, BUFER_RECEPCION) {
                Some(d) => salida.datos.push(d),
                None => salida.notas.push(String::from("trama recibida con un largo imposible")),
            }
            self.descriptor(false, i, self.m.recibidos.bus_en(i * BUFER_RECEPCION), BUFER_RECEPCION as u16);
            publicar();
            self.recepcion_leido += 1;
            if self.recepcion_leido & m.recepcion_indice == RANURAS as u32 {
                self.recepcion_leido = (self.recepcion_leido & m.recepcion_vuelta) ^ m.recepcion_vuelta;
            }
            self.publicar_leido();
        }
    }

    fn recoger_avisos(&mut self, salida: &mut Recogido) {
        for _ in 0..2 * RANURAS_AVISOS {
            let escrito = self.regs.leer32(AVISOS_ESCRITO);
            if escrito == u32::MAX {
                return;
            }
            let mismo_indice = escrito & INDICE_AVISOS == self.avisos_leido & INDICE_AVISOS;
            let misma_vuelta = escrito & VUELTA_AVISOS == self.avisos_leido & VUELTA_AVISOS;
            let i = (self.avisos_leido & INDICE_AVISOS) as usize;
            if (mismo_indice && !misma_vuelta) || i >= RANURAS_AVISOS {
                return;
            }
            recoger();
            if let Some(a) = Pcie::contenido(&self.m.avisados, i * BUFER_AVISO, BUFER_AVISO) {
                salida.avisos.push(a);
            }
            self.descriptor_de_aviso(i);
            publicar();
            self.avisos_leido += 1;
            if self.avisos_leido & INDICE_AVISOS == RANURAS_AVISOS as u32 {
                self.avisos_leido = (self.avisos_leido & VUELTA_AVISOS) ^ VUELTA_AVISOS;
            }
            self.regs.escribir32(AVISOS_LEIDO, self.avisos_leido);
        }
    }

    fn recoger_respuesta(&mut self, salida: &mut Recogido) {
        recoger();
        let r = Pcie::contenido(&self.m.respuesta, 0, BUFER_ORDEN);
        // Ya leída: que no se vuelva a tomar ni el chip la pise.
        self.m.respuesta.poner_cero(0, 4);
        self.regs.escribir32(RESPUESTA_BAJA, 0);
        self.regs.escribir32(RESPUESTA_ALTA, 0);
        if core::mem::take(&mut self.confirmando) {
            // Con esto el chip puede dormirse.
            self.regs.escribir32(INT_CPU, TOCA_SUENO_HECHO);
            return;
        }
        salida.respuestas.extend(r);
    }

    /// Atiende las causas que el chip tenga puestas.
    fn recorrer(&mut self, salida: &mut Recogido) {
        if self.detenido {
            return;
        }
        let causas = self.regs.leer32(ESTADO_INT);
        if causas == 0 || causas == u32::MAX {
            return;
        }
        // Se confirman escribiendo su complemento.
        self.regs.escribir32(ESTADO_INT, !causas);
        if causas & INT_ENVIADO != 0 {
            self.completar_envios(salida);
        }
        if causas & INT_RECIBIDO != 0 {
            self.recibir(salida);
        }
        if causas & INT_AVISO != 0 {
            self.recoger_avisos(salida);
        }
        if causas & INT_RESPUESTA != 0 {
            self.recoger_respuesta(salida);
        }
    }

    fn entregar_orden(&mut self, orden: &[u8]) -> Result<(), Fallo> {
        if self.detenido {
            return Err(Fallo::nuevo(Causa::Ausente, "el firmware está detenido"));
        }
        let paquete = con_cabecera(CLASE_ORDEN, orden);
        if paquete.len() > BUFER_ORDEN {
            return Err(Fallo::nuevo(Causa::Argumento, "la orden no cabe en su búfer"));
        }
        self.m.orden.copiar_a(0, &paquete);
        let respuesta = self.m.respuesta.bus();
        self.regs.escribir32(RESPUESTA_BAJA, respuesta as u32);
        self.regs.escribir32(RESPUESTA_ALTA, (respuesta >> 32) as u32);
        self.timbre(paquete.len());
        Ok(())
    }

    /// Nada de DMA ni de interrupciones a partir de aquí.
    fn callar(&mut self) {
        self.regs.escribir32(MASCARA_INT, 0);
        let _ = self.aparato.bus_maestro(false);
    }
}

impl Transporte for Pcie {
    fn mandar(&mut self, orden: &[u8]) -> Result<(), Fallo> {
        self.confirmando = false;
        self.entregar_orden(orden)
    }

    fn transmitir(&mut self, paquete: &[u8], marca: u32) -> Result<(), ErrorTx> {
        if self.detenido {
            return Err(ErrorTx::Ausente);
        }
        let entero = con_cabecera(CLASE_DATOS, paquete);
        if entero.len() > BUFER_ENVIO {
            return Err(ErrorTx::Medida);
        }
        if self.envio_lleno() {
            // Sus informes no se pierden: salen en el próximo aviso.
            let mut hechas = core::mem::take(&mut self.retenido);
            self.completar_envios(&mut hechas);
            if !hechas.vacio() {
                let _ = self.avisos.avisar(AVISO_PENDIENTE, [0; 4]);
            }
            self.retenido = hechas;
        }
        if self.envio_lleno() {
            self.lleno = true;
            self.regs.escribir32(INT_CPU, TOCA_DATOS);
            return Err(ErrorTx::ColaLlena);
        }
        let i = ((self.envio_escrito & self.mapa.envio_indice) >> self.mapa.corrido) as usize;
        let Some(ranura) = self.marcas.get_mut(i) else { return Err(ErrorTx::Desconocida) };
        *ranura = marca;
        self.m.enviados.copiar_a(i * BUFER_ENVIO, &entero);
        self.descriptor(true, i, self.m.enviados.bus_en(i * BUFER_ENVIO), entero.len() as u16);
        publicar();
        self.envio_escrito = self.avanzar_envio(self.envio_escrito);
        let valor = self.envio_escrito | (self.recepcion_leido & self.mapa.recepcion_entero);
        self.regs.escribir32(self.mapa.envio_escrito, valor);
        // Leer algo del enlace evita cuelgues del 8897 con ASPM.
        let _ = self.aparato.config_leer(0, 4);
        self.regs.escribir32(INT_CPU, TOCA_DATOS);
        Ok(())
    }

    fn atender(&mut self, numero: u32, _id: u64, salida: &mut Recogido) {
        salida.juntar(core::mem::take(&mut self.retenido));
        if numero == AVISO_PENDIENTE {
            self.recorrer(salida);
            return;
        }
        self.regs.escribir32(MASCARA_INT, 0);
        self.recorrer(salida);
        self.habilitar();
        if let Err(f) = self.irq.confirmar(0) {
            salida.notas.push(f.texto);
        }
    }

    fn sondear(&mut self, salida: &mut Recogido) {
        salida.juntar(core::mem::take(&mut self.retenido));
        self.recorrer(salida);
    }

    fn revisar(&mut self, salida: &mut Recogido) {
        if !self.ausente() {
            self.sondear(salida);
        }
    }

    fn despertar(&mut self) -> Result<(), Fallo> {
        let regs = &self.regs;
        let galleta = &self.m.galleta;
        let chip = self.chip;
        // El chip a veces no oye el primer toque: se insiste.
        let bien = espera::hasta(400_000, || {
            regs.escribir32(ESTADO_FIRMWARE, FIRMWARE_LISTO);
            espera::pausa_us(500);
            recoger();
            regs.leer32(ESTADO_INT) != 0 || (chip == 8766 && galleta.leer32(0) == GALLETA_DESPIERTO)
        });
        if bien { Ok(()) } else { Err(Fallo::plazo("despertar al chip")) }
    }

    fn dejar_dormir(&mut self, confirmacion: &[u8]) -> Result<(), Fallo> {
        self.entregar_orden(confirmacion)?;
        self.confirmando = true;
        Ok(())
    }

    fn orden_previa(&mut self) -> Option<(u16, Vec<u8>)> {
        // Dónde están los anillos y la galleta.
        let mut c = Vec::with_capacity(44);
        let anillos = [(&self.m.envio, RANURAS), (&self.m.recepcion, RANURAS), (&self.m.avisos, RANURAS_AVISOS)];
        for (anillo, ranuras) in anillos {
            c.extend_from_slice(&anillo.bus().to_le_bytes());
            c.extend_from_slice(&(ranuras as u32).to_le_bytes());
        }
        c.extend_from_slice(&self.m.galleta.bus().to_le_bytes());
        Some((hc::orden::ANILLOS_PCIE, c))
    }

    fn bufer(&self) -> u16 {
        if self.chip == 8766 { 2048 } else { 4096 }
    }

    fn busqueda_extendida(&self) -> bool {
        true
    }

    fn firmware(&self) -> &str {
        self.archivo
    }

    fn reiniciar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        self.callar();
        self.aparato.reiniciar().map_err(|e| Fallo::sistema("reiniciar la función PCIe", e))?;
        self.aparato.bus_maestro(true).map_err(|e| Fallo::sistema("activar el bus maestro", e))?;
        self.retenido = Recogido::default();
        self.cargar(diario)
    }

    fn suspender(&mut self) -> Vec<String> {
        self.callar();
        vec!["no se pone el chip en espera: no despierta al equipo por la red".to_string()]
    }

    fn reanudar(&mut self, diario: &mut Diario) -> Result<bool, Fallo> {
        self.aparato.bus_maestro(true).map_err(|e| Fallo::sistema("activar el bus maestro", e))?;
        if !self.detenido && self.regs.leer32(ESTADO_FIRMWARE) == FIRMWARE_LISTO {
            self.habilitar();
            // Lo que se quedó sin leer.
            self.avisos.avisar(AVISO_PENDIENTE, [0; 4])?;
            return Ok(false);
        }
        self.cargar(diario)?;
        Ok(true)
    }

    fn ausente(&self) -> bool {
        self.aparato.config_leer(0, 4).map_or(true, |v| v as u32 == u32::MAX)
    }

    fn describir(&self) -> String {
        format!("PCIe, interrupción {}", self.irq.nombre())
    }
}

impl Drop for Pcie {
    fn drop(&mut self) {
        self.regs.escribir32(EQUIPO_LISTO, 0);
        self.callar();
    }
}
