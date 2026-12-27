//! Una ranura SDHCI: órdenes, datos (ADMA2, SDMA o por registro), reloj,
//! voltajes, afinación y avisos.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::interfaz::Paquete;
use biblioteca::manija::Interrupcion;
use controlador::buses::acpi::{AparatoAcpi, Valor};
use controlador::espera;
use controlador::pci::{Coherente, Dma, Registros, Tramo, Vectores};
use controlador::{Causa, Fallo};
use sdmmc::{Ancho, Anfitrion, Capacidades, Carga, Clase, Comando, ErrorBus, Formato, Modo, Senal, Sucesos};

use crate::chips::{self, Chip, rareza};
use crate::registros::{self as reg, adma, alimentacion, aviso, cap, control, control2, estado, orden, reinicio, reloj, transferencia};

/// Entradas de la tabla ADMA2.
const DESCRIPTORES: usize = 256;
const BYTES_POR_DESCRIPTOR: usize = 65536;
const TRAMOS: u32 = 128;
const BLOQUES: u32 = 1024;
/// Límite de 512 KiB del DMA simple.
const FRONTERA_SDMA: u64 = 7;
/// Contador de espera de datos del controlador: el mayor; los plazos reales son
/// los del protocolo.
const PLAZO_MAXIMO: u8 = 0x0E;
/// Motor de cola (CQHCI) en los controladores que lo tienen.
const BASE_COLA: usize = 0x200;
/// UUID del `_DSM` de los SDHCI de Intel, en el orden de bytes de ACPI.
const DSM_INTEL: [u8; 16] =
    [0xA5, 0x3E, 0xC1, 0xF6, 0xCD, 0x65, 0x1F, 0x46, 0xAB, 0x7A, 0x29, 0xF7, 0xE8, 0xD5, 0xBD, 0x61];

/// De dónde llegan las interrupciones.
#[derive(Clone)]
pub enum Origen {
    Pci(Arc<Vectores>),
    Acpi(Arc<Interrupcion>),
}

impl Origen {
    fn confirmar(&self) {
        let _ = match self {
            Origen::Pci(v) => v.confirmar(0).map_err(drop),
            Origen::Acpi(i) => i.confirmar().map_err(drop),
        };
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Descriptor {
    /// 8 bytes: direcciones de 32 bits.
    Corto,
    /// 12 bytes: 64 bits antes de la versión 4.
    Largo,
    /// 16 bytes: 64 bits en modo de la versión 4.
    Cuarta,
}

impl Descriptor {
    fn bytes(self) -> usize {
        match self {
            Descriptor::Corto => 8,
            Descriptor::Largo => 12,
            Descriptor::Cuarta => 16,
        }
    }
}

enum Movimiento {
    Registro,
    Simple,
    Listas { tabla: Coherente, forma: Descriptor },
}

/// Cómo se arma la ranura.
pub struct Armado {
    pub nombre: String,
    pub registros: Registros,
    pub chip: Chip,
    pub rarezas: u32,
    pub aparato_pci: u16,
    pub pci: Option<Arc<Aparato>>,
    pub acpi: Option<Box<dyn AparatoAcpi>>,
    pub origen: Origen,
    pub dma: Option<Dma>,
}

pub struct Ranura {
    nombre: String,
    pub(crate) r: Registros,
    pub(crate) chip: Chip,
    pub(crate) rarezas: u32,
    pub(crate) aparato_pci: u16,
    pub(crate) pci: Option<Arc<Aparato>>,
    acpi: Option<Box<dyn AparatoAcpi>>,
    /// Funciones que anuncia el `_DSM` de Intel.
    dsm: u32,
    origen: Origen,
    version: u32,
    caps: u32,
    caps1: u32,
    base_hz: u32,
    multiplicador: u32,
    cap: Capacidades,
    dma: Option<Dma>,
    movimiento: Movimiento,
    version4: bool,
    pub(crate) modo: Modo,
    ancho: Ancho,
    /// Reloj pedido y reloj que quedó.
    pedido_hz: u32,
    hz: u32,
    /// Solo señales a 1,8 V.
    pub(crate) solo_180: bool,
    /// Las lecturas largas necesitan CMD12 automática.
    pub(crate) siempre_cmd12: bool,
    tarjeta_avisa: bool,
    cola: bool,
    pendiente: Sucesos,
    interrupciones: u32,
    ausente: bool,
    ultimo_error: String,
    /// La última afinación dio un punto de muestreo.
    afinado: bool,
}

impl Drop for Ranura {
    /// A un aparato ACPI nadie le corta el bus al soltarlo, como a los de PCI:
    /// se reinicia aquí, antes de que su memoria sea de otro.
    fn drop(&mut self) {
        if self.acpi.is_some() && self.dma.is_some() {
            self.r.escribir8(reg::REINICIO, reinicio::TODO);
            let _ = espera::hasta(100_000, || self.r.leer8(reg::REINICIO) & reinicio::TODO == 0);
        }
    }
}

impl Ranura {
    /// Lee las capacidades, reinicia y deja la ranura apagada.
    pub fn nueva(a: Armado) -> Result<Ranura, Fallo> {
        if a.registros.largo() < reg::VENTANA {
            return Err(Fallo::protocolo(format!("{}: una ventana de {:#x} bytes no es de un SDHCI", a.nombre, a.registros.largo())));
        }
        let mut s = Ranura {
            nombre: a.nombre,
            r: a.registros,
            chip: a.chip,
            rarezas: a.rarezas,
            aparato_pci: a.aparato_pci,
            pci: a.pci,
            acpi: a.acpi,
            dsm: 0,
            origen: a.origen,
            version: 0,
            caps: 0,
            caps1: 0,
            base_hz: 0,
            multiplicador: 0,
            cap: Capacidades::default(),
            dma: None,
            movimiento: Movimiento::Registro,
            version4: false,
            modo: Modo::Antiguo,
            ancho: Ancho::Uno,
            pedido_hz: 0,
            hz: 0,
            solo_180: false,
            siempre_cmd12: false,
            tarjeta_avisa: false,
            cola: false,
            pendiente: Sucesos::default(),
            interrupciones: 0,
            ausente: false,
            ultimo_error: String::new(),
            afinado: false,
        };
        if s.r.leer32(reg::ESTADO) == u32::MAX && s.r.leer32(reg::CAPACIDADES) == u32::MAX {
            return Err(Fallo::ausente(&s.nombre));
        }
        s.reiniciar(reinicio::TODO)?;
        s.leer_capacidades()?;
        s.preparar_dma(a.dma)?;
        s.preparar_chip()?;
        s.consultar_dsm();
        s.armar_capacidades();
        s.programar_avisos();
        Ok(s)
    }

    fn leer_capacidades(&mut self) -> Result<(), Fallo> {
        let v = self.r.leer16(reg::VERSION);
        self.version = u32::from(v & 0xFF);
        self.caps = self.r.leer32(reg::CAPACIDADES);
        self.caps1 = if self.version >= 2 { self.r.leer32(reg::CAPACIDADES1) } else { 0 };
        if self.chip == Chip::RicohMmc {
            // No las declara bien: 33 MHz de base y de espera, 3,3 V y DMA simple.
            self.caps = 0x21 | (0x21 << 8) | cap::PLAZO_EN_MHZ | cap::V330 | cap::ALTA | cap::SDMA;
            self.caps1 = 0;
        }
        // En las primeras JMicron el motor ADMA falla.
        if self.chip == Chip::Jmicron && self.rarezas & rareza::DMA32 != 0 && (v >> 8) < 0xAC {
            self.rarezas |= rareza::SIN_ADMA;
        }
        let mascara = if self.version >= 2 { 0xFF } else { 0x3F };
        self.base_hz = ((self.caps >> 8) & mascara).saturating_mul(1_000_000);
        if self.base_hz == 0 {
            return Err(Fallo::protocolo(format!("{}: el controlador no dice su reloj base (capacidades {:#010x})", self.nombre, self.caps)));
        }
        let m = (self.caps1 >> 16) & 0xFF;
        self.multiplicador = if m == 0 { 0 } else { m + 1 };
        Ok(())
    }

    fn preparar_dma(&mut self, dma: Option<Dma>) -> Result<(), Fallo> {
        let Some(dma) = dma else {
            return Ok(());
        };
        if self.rarezas & rareza::SIN_DMA != 0 {
            return Ok(());
        }
        let listas = self.caps & cap::ADMA2 != 0 && self.rarezas & rareza::SIN_ADMA == 0 && self.version >= 1;
        if listas {
            let ancho = self.rarezas & rareza::DMA32 == 0;
            // El GL9763E usa el modo de la versión 4 para su cola.
            let cuarta = self.chip == Chip::Gl9763e && self.version >= 3 && ancho && self.caps & cap::BITS64_V4 != 0;
            let forma = if cuarta {
                Descriptor::Cuarta
            } else if ancho && self.caps & cap::BITS64 != 0 {
                Descriptor::Largo
            } else {
                Descriptor::Corto
            };
            self.version4 = cuarta;
            let tabla = dma.coherente(DESCRIPTORES * forma.bytes())?;
            if forma == Descriptor::Corto && tabla.bus() > u64::from(u32::MAX) {
                return Err(Fallo::protocolo("la tabla ADMA quedó por encima de 4 GiB"));
            }
            self.movimiento = Movimiento::Listas { tabla, forma };
            self.dma = Some(dma);
            self.modo_version4();
        } else if self.caps & cap::SDMA != 0 || self.rarezas & rareza::DMA_FORZADO != 0 {
            self.movimiento = Movimiento::Simple;
            self.dma = Some(dma);
        }
        Ok(())
    }

    /// Los bits de dirección con que hay que crear el dominio DMA.
    pub fn bits_dma(registros: &Registros, rarezas: u32) -> u32 {
        let caps = if registros.largo() >= reg::VENTANA { registros.leer32(reg::CAPACIDADES) } else { 0 };
        let listas = caps & cap::ADMA2 != 0 && rarezas & rareza::SIN_ADMA == 0;
        if listas && rarezas & rareza::DMA32 == 0 && caps & cap::BITS64 != 0 { 64 } else { 32 }
    }

    fn modo_version4(&mut self) {
        if self.version4 {
            self.r.cambiar16(reg::CONTROL2, 0, control2::VERSION4 | control2::DIRECCIONES_64);
        }
    }

    fn consultar_dsm(&mut self) {
        if !matches!(self.chip, Chip::Intel { .. }) {
            return;
        }
        let Some(a) = &self.acpi else {
            return;
        };
        if let Ok(Valor::Bytes(b)) = a.dsm(DSM_INTEL, 0, 0, Valor::Paquete(Vec::new())) {
            let mut v = [0u8; 4];
            for (d, o) in v.iter_mut().zip(&b) {
                *d = *o;
            }
            self.dsm = u32::from_le_bytes(v);
        }
    }

    /// Llama a la función `n` del `_DSM` si el firmware la anuncia.
    fn dsm_intel(&self, n: u32) {
        if self.dsm & (1 << n) != 0
            && let Some(a) = &self.acpi
        {
            let _ = a.dsm(DSM_INTEL, 0, u64::from(n), Valor::Paquete(Vec::new()));
        }
    }

    fn armar_capacidades(&mut self) {
        let r = self.rarezas;
        let emmc = r & rareza::EMMC != 0;
        let tercera = self.version >= 2;
        let mut ocr = 0;
        if self.caps & cap::V330 != 0 {
            ocr |= sdmmc::ocr::V330;
        }
        if self.caps & cap::V300 != 0 {
            ocr |= sdmmc::ocr::V300;
        }
        if self.caps & cap::V180 != 0 && (emmc || r & rareza::SOLO_SDIO != 0) {
            ocr |= sdmmc::ocr::BAJO;
        }
        if ocr == 0 {
            ocr = sdmmc::ocr::V330;
        }
        let rapidos = tercera && self.caps1 & (cap::SDR50 | cap::SDR104 | cap::DDR50) != 0;
        let mut uhs = 0;
        if rapidos {
            uhs |= sdmmc::uhs::SDR12 | sdmmc::uhs::SDR25;
            if self.caps1 & cap::SDR104 != 0 {
                uhs |= sdmmc::uhs::SDR50 | sdmmc::uhs::SDR104;
            }
            if self.caps1 & cap::SDR50 != 0 {
                uhs |= sdmmc::uhs::SDR50;
            }
            if self.caps1 & cap::DDR50 != 0 && r & rareza::SIN_DDR50 == 0 {
                uhs |= sdmmc::uhs::DDR50;
            }
        }
        let ocho = emmc && self.caps & cap::OCHO != 0 || self.chip == Chip::Gl9763e;
        let hs200 = tercera && self.caps1 & cap::SDR104 != 0 || self.chip == Chip::Gl9763e;
        let hs400 = ocho
            && (r & rareza::HS400_EN_CAPS != 0 && self.caps1 & cap::HS400 != 0
                || self.chip == Chip::Gl9763e
                || self.chip == Chip::AmdEmmc && self.caps1 & cap::DDR50 != 0 && hs200);
        // El estrobo mejorado: los Intel con cola (menos Gemini Lake) y el GL9763E.
        let hs400es = hs400
            && (matches!(self.chip, Chip::Intel { cola: true }) && self.aparato_pci != 0x31cc || self.chip == Chip::Gl9763e);
        let (tramos, bytes_tramo) = match self.movimiento {
            Movimiento::Listas { .. } => (TRAMOS, BYTES_POR_DESCRIPTOR as u32),
            Movimiento::Simple => (1, BYTES_POR_DESCRIPTOR as u32),
            Movimiento::Registro => (0, 4096),
        };
        let con_cola = match self.chip {
            Chip::Intel { cola } => cola,
            Chip::Gl9763e => self.gl9763e_con_cola(),
            _ => false,
        } && matches!(self.movimiento, Movimiento::Listas { .. })
            && self.r.largo() >= BASE_COLA + 0x100;
        let larga = matches!(self.movimiento, Movimiento::Listas { forma: Descriptor::Largo | Descriptor::Cuarta, .. });
        let divisor_maximo = if tercera { 2046 } else { 256 };
        let multiplicado = self.base_hz.saturating_mul(self.multiplicador.max(1));
        let mut tipos = sdmmc::tipos::SD | sdmmc::tipos::MMC | sdmmc::tipos::SDIO;
        if emmc {
            tipos = sdmmc::tipos::MMC;
        }
        if r & rareza::SOLO_SDIO != 0 {
            tipos = sdmmc::tipos::SDIO;
        }
        if r & rareza::SIN_SDIO != 0 {
            tipos &= !sdmmc::tipos::SDIO;
        }
        self.cap = Capacidades {
            ocr,
            reloj_min: (self.base_hz / divisor_maximo).max(100_000),
            reloj_max: multiplicado,
            cuatro: true,
            ocho,
            alta: self.caps & cap::ALTA != 0,
            uhs,
            ddr52: emmc && self.caps1 & cap::DDR50 != 0,
            hs200,
            hs400,
            hs400es,
            senal_180: uhs != 0 || emmc || self.solo_180,
            senal_120: false,
            corriente_180: ((self.r.leer32(reg::CORRIENTE) >> 16) & 0xFF) * 4,
            bloques: BLOQUES,
            tramos,
            bytes_tramo,
            alineacion: 4,
            frontera: 0,
            cmd12: true,
            // Con CMD12 obligatoria en las lecturas, el protocolo no usa CMD23.
            cmd23: !self.siempre_cmd12,
            extraible: r & (rareza::EMMC | rareza::SOLO_SDIO) == 0,
            express: matches!(self.chip, Chip::O2(0x9860..=0x9863)),
            cola: con_cola,
            cola_larga: larga,
            cola_corta: larga && !self.version4,
            tipos,
        };
    }

    // ---- reinicios y avisos -------------------------------------------------

    fn reiniciar(&mut self, mascara: u8) -> Result<(), Fallo> {
        if mascara & reinicio::TODO != 0 && self.rarezas & rareza::RELOJ_ANTES != 0 {
            self.r.escribir16(reg::RELOJ, reloj::INTERNO);
            espera::pausa_ms(1);
        }
        self.r.escribir8(reg::REINICIO, mascara);
        if !espera::hasta(100_000, || self.r.leer8(reg::REINICIO) & mascara == 0) {
            if self.r.leer8(reg::REINICIO) == 0xFF {
                self.ausente = true;
                return Err(Fallo::ausente(&self.nombre));
            }
            return Err(Fallo::plazo(&format!("{}: el reinicio {:#x} no termina", self.nombre, mascara)));
        }
        Ok(())
    }

    fn reiniciar_todo(&mut self) -> Result<(), Fallo> {
        self.reiniciar(reinicio::TODO)?;
        self.hz = 0;
        self.pedido_hz = 0;
        self.cola = false;
        self.modo_version4();
        self.tras_reinicio();
        self.programar_avisos();
        Ok(())
    }

    fn programar_avisos(&mut self) {
        let mut estados = aviso::RESPUESTA
            | aviso::FIN_DATOS
            | aviso::FIN_DMA
            | aviso::LUGAR_PARA_ESCRIBIR
            | aviso::DATOS_PARA_LEER
            | aviso::INSERCION
            | aviso::RETIRO
            | aviso::ERRORES;
        let mut senales = 0;
        if self.cap.extraible {
            senales |= aviso::INSERCION | aviso::RETIRO;
        }
        if self.tarjeta_avisa {
            estados |= aviso::TARJETA;
            senales |= aviso::TARJETA;
        }
        if self.cola {
            estados |= aviso::CQE;
            senales |= aviso::CQE | aviso::ERRORES;
        }
        self.r.escribir32(reg::AVISOS_ACTIVOS, estados);
        self.r.escribir32(reg::AVISOS_SENAL, senales);
    }

    /// Anota lo que no es de la orden en curso y lo baja.
    fn guardar_ajenos(&mut self, s: u32) {
        if s & (aviso::INSERCION | aviso::RETIRO) != 0 {
            self.pendiente.cambio_tarjeta = true;
            self.r.escribir32(reg::AVISOS, s & (aviso::INSERCION | aviso::RETIRO));
        }
        if s & aviso::TARJETA != 0 && self.tarjeta_avisa {
            self.pendiente.tarjeta_pide = true;
            self.tarjeta_avisa = false;
            self.programar_avisos();
        }
    }

    fn leer_avisos(&mut self) -> Sucesos {
        let s = self.r.leer32(reg::AVISOS);
        if s == u32::MAX {
            self.ausente = true;
            return Sucesos { cambio_tarjeta: true, ..Sucesos::default() };
        }
        self.guardar_ajenos(s);
        if self.cola {
            if s & aviso::CQE != 0 {
                self.pendiente.cola = true;
            }
            if s & aviso::ERRORES != 0 {
                self.pendiente.error_cola = true;
                self.ultimo_error = format!("error con la cola: avisos {:#010x}", s);
            }
            self.r.escribir32(reg::AVISOS, s & (aviso::CQE | aviso::ERRORES));
        }
        if s != 0 {
            self.pendiente.interrupciones = 1;
            self.interrupciones = self.interrupciones.wrapping_add(1);
        }
        core::mem::take(&mut self.pendiente)
    }

    // ---- órdenes ------------------------------------------------------------

    fn error(&mut self, clase: Clase, comando: &Comando, que: &str) -> ErrorBus {
        let texto = format!(
            "{}: CMD{} arg {:#010x}: {} (estado {:#010x}, avisos {:#010x}, control2 {:#06x}, reloj {:#06x})",
            self.nombre,
            comando.indice,
            comando.argumento,
            que,
            self.r.leer32(reg::ESTADO),
            self.r.leer32(reg::AVISOS),
            self.r.leer16(reg::CONTROL2),
            self.r.leer16(reg::RELOJ),
        );
        self.ultimo_error = texto.clone();
        // Las líneas quedan libres para la próxima orden.
        let _ = self.reiniciar(reinicio::ORDEN | reinicio::DATOS);
        self.r.escribir32(reg::AVISOS, !(aviso::TARJETA | aviso::INSERCION | aviso::RETIRO));
        ErrorBus::nuevo(clase, texto)
    }

    /// Espera alguno de `bits` o un error. `Ok` con lo leído.
    fn esperar_aviso(&mut self, comando: &Comando, bits: u32, plazo_us: u64) -> Result<u32, ErrorBus> {
        let mut s = 0;
        let llego = espera::hasta(plazo_us, || {
            s = self.r.leer32(reg::AVISOS);
            s & (bits | aviso::ERROR) != 0 || s == u32::MAX
        });
        if s == u32::MAX {
            self.ausente = true;
            return Err(ErrorBus::nuevo(Clase::Anfitrion, format!("{}: el controlador desapareció", self.nombre)));
        }
        self.guardar_ajenos(s);
        if s & aviso::ERROR != 0 {
            let clase = if s & aviso::PLAZO_ORDEN != 0 {
                Clase::SinRespuesta
            } else if s & (aviso::CRC_ORDEN | aviso::FIN_ORDEN | aviso::INDICE) != 0 {
                Clase::Respuesta
            } else if s & (aviso::CRC_DATOS | aviso::FIN_DATOS_MAL | aviso::AFINACION) != 0 {
                Clase::Datos
            } else if s & aviso::PLAZO_DATOS != 0 {
                Clase::Plazo
            } else if s & aviso::ADMA != 0 {
                Clase::Dma
            } else if s & aviso::AUTOMATICA != 0 {
                Clase::Respuesta
            } else {
                Clase::Anfitrion
            };
            let detalle = format!(
                "error {:#010x}, automática {:#06x}, ADMA {:#04x}",
                s,
                self.r.leer16(reg::ERROR_AUTOMATICO),
                self.r.leer8(reg::ERROR_ADMA)
            );
            return Err(self.error(clase, comando, &detalle));
        }
        if !llego {
            let clase = if bits == aviso::RESPUESTA { Clase::SinRespuesta } else { Clase::Plazo };
            return Err(self.error(clase, comando, "el controlador no avisó a tiempo"));
        }
        self.r.escribir32(reg::AVISOS, s & bits);
        Ok(s)
    }

    /// Escribe la dirección o la tabla del DMA. `false` si no puede con los tramos.
    fn preparar_tramos(&mut self, tramos: &[Tramo], bytes: usize) -> Result<(), &'static str> {
        let total = tramos.iter().fold(0usize, |t, x| t.saturating_add(x.largo));
        if total < bytes {
            return Err("los tramos no cubren los datos");
        }
        match &self.movimiento {
            Movimiento::Registro => Err("la ranura no tiene DMA"),
            Movimiento::Simple => {
                let Some(t) = tramos.first() else {
                    return Err("sin tramos");
                };
                if t.largo < bytes || t.bus.saturating_add(bytes as u64) > 1 << 32 || t.bus % 4 != 0 {
                    return Err("el DMA simple necesita un solo tramo alineado bajo 4 GiB");
                }
                self.r.escribir32(reg::SDMA, t.bus as u32);
                self.r.cambiar8(reg::CONTROL, control::DMA_MASCARA, 0);
                Ok(())
            }
            Movimiento::Listas { tabla, forma } => {
                let forma = *forma;
                let mut quedan = bytes;
                let mut n = 0;
                for t in tramos {
                    let mut bus = t.bus;
                    let mut largo = t.largo.min(quedan);
                    if largo != 0 && bus % 4 != 0 {
                        return Err("un tramo no está alineado a 4 bytes");
                    }
                    while largo != 0 {
                        if n >= DESCRIPTORES {
                            return Err("demasiados tramos");
                        }
                        let trozo = largo.min(BYTES_POR_DESCRIPTOR);
                        let d = n * forma.bytes();
                        quedan -= trozo;
                        let fin = if quedan == 0 { adma::FIN } else { 0 };
                        tabla.escribir::<u16>(d, adma::VALIDO_TRANSFERIR | fin);
                        // 65536 bytes se escribe como 0.
                        tabla.escribir::<u16>(d + 2, (trozo & 0xFFFF) as u16);
                        tabla.escribir::<u32>(d + 4, bus as u32);
                        if forma != Descriptor::Corto {
                            tabla.escribir::<u32>(d + 8, (bus >> 32) as u32);
                        } else if bus.saturating_add(trozo as u64) > 1 << 32 {
                            return Err("un tramo quedó por encima de 4 GiB");
                        }
                        if forma == Descriptor::Cuarta {
                            tabla.escribir::<u32>(d + 12, 0);
                        }
                        bus += trozo as u64;
                        largo -= trozo;
                        n += 1;
                    }
                    if quedan == 0 {
                        break;
                    }
                }
                controlador::pci::dma::publicar();
                let base = tabla.bus();
                self.r.escribir32(reg::ADMA, base as u32);
                if forma != Descriptor::Corto {
                    self.r.escribir32(reg::ADMA_ALTA, (base >> 32) as u32);
                }
                // En la versión 4 el tamaño de dirección va en CONTROL2.
                let seleccion = if forma == Descriptor::Largo { control::ADMA64 } else { control::ADMA32 };
                self.r.cambiar8(reg::CONTROL, control::DMA_MASCARA, seleccion);
                Ok(())
            }
        }
    }

    fn leer_bufer(&mut self, comando: &Comando, destino: &mut [u8]) -> Result<(), ErrorBus> {
        let bloque = usize::from(comando.bloque).max(1);
        for trozo in destino.chunks_mut(bloque).take(comando.bloques as usize) {
            if self.r.leer32(reg::ESTADO) & estado::PUEDE_LEER == 0 {
                self.esperar_aviso(comando, aviso::DATOS_PARA_LEER, u64::from(comando.plazo_ms.max(100)) * 1000)?;
            }
            self.r.escribir32(reg::AVISOS, aviso::DATOS_PARA_LEER);
            for palabra in trozo.chunks_mut(4) {
                let v = self.r.leer32(reg::DATOS).to_le_bytes();
                for (d, o) in palabra.iter_mut().zip(v) {
                    *d = o;
                }
            }
        }
        Ok(())
    }

    fn escribir_bufer(&mut self, comando: &Comando, datos: &[u8]) -> Result<(), ErrorBus> {
        let bloque = usize::from(comando.bloque).max(1);
        for trozo in datos.chunks(bloque).take(comando.bloques as usize) {
            if !espera::hasta(u64::from(comando.plazo_ms.max(100)) * 1000, || {
                self.r.leer32(reg::ESTADO) & estado::PUEDE_ESCRIBIR != 0 || self.r.leer32(reg::AVISOS) & aviso::ERROR != 0
            }) {
                return Err(self.error(Clase::Plazo, comando, "el búfer no quedó libre"));
            }
            if self.r.leer32(reg::AVISOS) & aviso::ERROR != 0 {
                self.esperar_aviso(comando, aviso::LUGAR_PARA_ESCRIBIR, 0)?;
            }
            self.r.escribir32(reg::AVISOS, aviso::LUGAR_PARA_ESCRIBIR);
            for palabra in trozo.chunks(4) {
                let mut v = [0u8; 4];
                for (d, o) in v.iter_mut().zip(palabra) {
                    *d = *o;
                }
                self.r.escribir32(reg::DATOS, u32::from_le_bytes(v));
            }
        }
        Ok(())
    }

    /// Espera el fin de los datos, reanudando el DMA simple en cada frontera.
    fn esperar_fin(&mut self, comando: &Comando, simple: bool) -> Result<(), ErrorBus> {
        let plazo = u64::from(comando.plazo_ms.max(100)) * 1000;
        // Cada vuelta de DMA simple es una frontera; más es un controlador roto.
        for _ in 0..=comando.bloques / 64 + 2 {
            let quiero = aviso::FIN_DATOS | if simple { aviso::FIN_DMA } else { 0 };
            let s = self.esperar_aviso(comando, quiero, plazo)?;
            if s & aviso::FIN_DATOS != 0 {
                return Ok(());
            }
            let sigue = self.r.leer32(reg::SDMA);
            self.r.escribir32(reg::SDMA, sigue);
        }
        Err(self.error(Clase::Dma, comando, "el DMA simple no termina"))
    }

    fn enviar(&mut self, comando: &Comando, carga: Carga<'_>) -> Result<[u32; 4], ErrorBus> {
        let con_datos = comando.bloque > 0 && comando.bloques > 0;
        let parada = comando.indice == 12;
        let mut inhibe = estado::ORDEN_OCUPADA;
        if (con_datos || comando.formato == Formato::R1b) && !parada {
            inhibe |= estado::DATOS_OCUPADOS;
        }
        if !espera::hasta(u64::from(comando.plazo_ms.max(100)) * 1000, || self.r.leer32(reg::ESTADO) & inhibe == 0) {
            return Err(self.error(Clase::Plazo, comando, "las líneas siguen ocupadas"));
        }
        self.r.escribir32(reg::AVISOS, !(aviso::TARJETA | aviso::INSERCION | aviso::RETIRO | aviso::CQE));

        let mut modo = 0u16;
        let mut usa_dma = false;
        if con_datos {
            let bytes = usize::from(comando.bloque).saturating_mul(comando.bloques as usize);
            if comando.bloque > 0x800 || comando.bloques > 0xFFFF {
                return Err(self.error(Clase::Anfitrion, comando, "bloque o cuenta fuera de rango"));
            }
            modo = transferencia::CONTAR_BLOQUES;
            if comando.bloques > 1 {
                modo |= transferencia::VARIOS;
                if comando.detener {
                    modo |= transferencia::CMD12_AUTOMATICA;
                }
            }
            if carga.lee() {
                modo |= transferencia::LEER;
            }
            let preparado = match &carga {
                Carga::LeerDma(t) | Carga::EscribirDma(t) => {
                    usa_dma = true;
                    modo |= transferencia::DMA;
                    self.preparar_tramos(t, bytes)
                }
                Carga::Leer(b) if b.len() < bytes => Err("el destino es más chico que los datos"),
                Carga::Escribir(b) if b.len() < bytes => Err("faltan datos"),
                Carga::Nada => Err("una orden de datos sin datos"),
                _ => Ok(()),
            };
            if let Err(motivo) = preparado {
                return Err(self.error(Clase::Anfitrion, comando, motivo));
            }
            self.r.escribir16(reg::BLOQUE, ((FRONTERA_SDMA << 12) as u16) | comando.bloque);
            self.r.escribir16(reg::CUENTA, comando.bloques as u16);
        }
        if con_datos || comando.formato == Formato::R1b {
            self.r.escribir8(reg::PLAZO, PLAZO_MAXIMO);
        }
        self.r.escribir32(reg::ARGUMENTO, comando.argumento);
        self.r.escribir16(reg::TRANSFERENCIA, modo);

        let mut bandera = match comando.formato {
            Formato::Nada => 0,
            Formato::R2 => orden::RESPUESTA_LARGA | orden::CRC,
            Formato::R3 | Formato::R4 => orden::RESPUESTA_CORTA,
            Formato::R1b => orden::RESPUESTA_CON_ESPERA | orden::CRC | orden::INDICE,
            Formato::R1 | Formato::R5 | Formato::R6 | Formato::R7 => orden::RESPUESTA_CORTA | orden::CRC | orden::INDICE,
        };
        if con_datos {
            bandera |= orden::DATOS;
        }
        if parada {
            bandera |= orden::ABORTAR;
        }
        self.r.escribir16(reg::ORDEN, (u16::from(comando.indice) << 8) | bandera);

        self.esperar_aviso(comando, aviso::RESPUESTA, 1_000_000)?;
        let mut respuesta = [0u32; 4];
        if comando.formato == Formato::R2 {
            // El controlador quita el CRC: hay que correr todo ocho bits.
            for (i, v) in respuesta.iter_mut().enumerate() {
                *v = self.r.leer32(reg::RESPUESTA + (3 - i) * 4);
            }
            for i in 0..4 {
                let sigue = if i < 3 { respuesta[i + 1] >> 24 } else { 0 };
                respuesta[i] = (respuesta[i] << 8) | sigue;
            }
        } else if comando.formato != Formato::Nada {
            respuesta[0] = self.r.leer32(reg::RESPUESTA);
        }

        if con_datos {
            match carga {
                Carga::Leer(b) => {
                    self.leer_bufer(comando, b)?;
                    self.esperar_fin(comando, false)?;
                }
                Carga::Escribir(b) => {
                    self.escribir_bufer(comando, b)?;
                    self.esperar_fin(comando, false)?;
                }
                _ => {
                    let simple = usa_dma && matches!(self.movimiento, Movimiento::Simple);
                    self.esperar_fin(comando, simple)?;
                    controlador::pci::dma::recoger();
                }
            }
        } else if comando.formato == Formato::R1b && !parada {
            self.esperar_aviso(comando, aviso::FIN_DATOS, u64::from(comando.plazo_ms.max(100)) * 1000)?;
        }
        Ok(respuesta)
    }

    // ---- reloj, voltaje y afinación ------------------------------------------

    /// El divisor para `hz` o menos y el reloj que queda.
    fn divisor(&self, hz: u32) -> (u16, u32) {
        let campo = |d: u32| ((d & 0xFF) << 8) as u16 | (((d & 0x300) >> 8) << 6) as u16;
        if self.version >= 2 {
            if self.multiplicador != 0 {
                let base = u64::from(self.base_hz) * u64::from(self.multiplicador);
                for d in 1..=1024u32 {
                    if base / u64::from(d) <= u64::from(hz) {
                        let real = u32::try_from(base / u64::from(d)).unwrap_or(hz);
                        return (campo(d - 1) | reloj::PROGRAMABLE, real);
                    }
                }
            }
            if self.base_hz <= hz {
                return (0, self.base_hz);
            }
            let mut d = 2u32;
            while d < 2046 && self.base_hz / d > hz {
                d += 2;
            }
            (campo(d >> 1), self.base_hz / d)
        } else {
            let mut d = 1u32;
            while d < 256 && self.base_hz / d > hz {
                d *= 2;
            }
            (campo(d >> 1), self.base_hz / d)
        }
    }

    fn poner_reloj(&mut self, hz: u32) -> Result<u32, Fallo> {
        self.antes_del_reloj(hz);
        self.r.escribir16(reg::RELOJ, 0);
        self.pedido_hz = hz;
        self.hz = 0;
        if hz == 0 {
            self.despues_del_reloj();
            return Ok(0);
        }
        let (divisor, real) = self.divisor(hz);
        self.pll_para(hz);
        if !self.encender_reloj_propio(divisor) {
            let mut v = divisor | reloj::INTERNO;
            self.r.escribir16(reg::RELOJ, v);
            if !espera::hasta(150_000, || self.r.leer16(reg::RELOJ) & reloj::ESTABLE != 0) {
                return Err(Fallo::plazo(&format!("{}: el reloj interno no se estabiliza", self.nombre)));
            }
            if self.version4 && self.version >= 4 {
                v |= reloj::PLL;
                self.r.escribir16(reg::RELOJ, v);
                if !espera::hasta(150_000, || self.r.leer16(reg::RELOJ) & reloj::ESTABLE != 0) {
                    return Err(Fallo::plazo(&format!("{}: el PLL no se estabiliza", self.nombre)));
                }
            }
            self.r.escribir16(reg::RELOJ, v | reloj::TARJETA);
        }
        self.despues_del_reloj();
        self.hz = real;
        Ok(real)
    }

    /// Un bloque de afinación leído como datos normales (para la afinación de AMD).
    fn probar_muestreo(&mut self, indice: u8, bytes: u16) -> bool {
        let mut destino = vec![0u8; usize::from(bytes)];
        let c = Comando { indice, argumento: 0, formato: Formato::R1, bloque: bytes, bloques: 1, detener: false, plazo_ms: 150 };
        self.enviar(&c, Carga::Leer(&mut destino)).is_ok()
    }

    fn afinar_amd(&mut self, indice: u8, bytes: u16) -> Result<(), ErrorBus> {
        self.amd_reiniciar_muestreo();
        let (mut largo, mut mejor, mut fin) = (0u32, 0u32, 0u32);
        for fase in 0..12 {
            self.amd_fase(fase);
            if !self.probar_muestreo(indice, bytes) {
                largo = 0;
                espera::pausa_ms(4);
                let _ = self.reiniciar(reinicio::ORDEN | reinicio::DATOS);
            } else {
                largo += 1;
                if largo > mejor {
                    mejor = largo;
                    fin = fase;
                }
            }
        }
        if mejor == 0 {
            return Err(ErrorBus::nuevo(Clase::Datos, format!("{}: ninguna fase de muestreo sirve", self.nombre)));
        }
        self.amd_fase(fin - mejor / 2);
        self.amd_afinacion_manual();
        Ok(())
    }

    /// La afinación de la norma: órdenes de afinación hasta que el controlador
    /// baja EXEC_TUNING. `una_sola` espera en vez de repetir (O2).
    fn afinar_norma(&mut self, indice: u8, bytes: u16, una_sola: bool) -> Result<(), ErrorBus> {
        let comando = Comando { indice, argumento: 0, formato: Formato::R1, bloque: bytes, bloques: 1, detener: false, plazo_ms: 150 };
        self.r.cambiar16(reg::CONTROL2, 0, control2::AFINAR);
        self.r.escribir32(reg::AVISOS_ACTIVOS, aviso::DATOS_PARA_LEER);
        self.r.escribir32(reg::AVISOS_SENAL, 0);
        let mut fallo = None;
        for _ in 0..40 {
            self.r.escribir32(reg::AVISOS, aviso::DATOS_PARA_LEER);
            self.r.escribir16(reg::BLOQUE, ((FRONTERA_SDMA << 12) as u16) | bytes);
            self.r.escribir16(reg::TRANSFERENCIA, transferencia::LEER);
            self.r.escribir32(reg::ARGUMENTO, 0);
            let bandera = orden::RESPUESTA_CORTA | orden::CRC | orden::INDICE | orden::DATOS;
            self.r.escribir16(reg::ORDEN, (u16::from(indice) << 8) | bandera);
            if !espera::hasta(50_000, || self.r.leer32(reg::AVISOS) & aviso::DATOS_PARA_LEER != 0) {
                fallo = Some("el bloque de afinación no llegó");
                break;
            }
            if una_sola {
                let _ = espera::hasta(150_000, || self.r.leer16(reg::CONTROL2) & control2::AFINAR == 0);
                break;
            }
            if self.r.leer16(reg::CONTROL2) & control2::AFINAR == 0 {
                break;
            }
        }
        self.programar_avisos();
        let c2 = self.r.leer16(reg::CONTROL2);
        if fallo.is_none() && c2 & control2::AFINAR == 0 && c2 & control2::AFINADO != 0 {
            return Ok(());
        }
        self.r.cambiar16(reg::CONTROL2, control2::AFINAR | control2::AFINADO, 0);
        let texto = fallo.unwrap_or("el controlador no encontró un punto de muestreo");
        let e = self.error(Clase::Datos, &comando, texto);
        // CMD12 saca a la tarjeta de la afinación a medias.
        let parar = Comando { indice: 12, argumento: 0, formato: Formato::R1b, bloque: 0, bloques: 0, detener: false, plazo_ms: 100 };
        let _ = self.enviar(&parar, Carga::Nada);
        Err(e)
    }

    fn poner_alimentacion(&mut self, v: u8) {
        if self.rarezas & rareza::ALIMENTACION_DIRECTA == 0 {
            self.r.escribir8(reg::ALIMENTACION, 0);
        }
        self.r.escribir8(reg::ALIMENTACION, v);
        self.r.escribir8(reg::ALIMENTACION, v | alimentacion::ENCENDIDA);
        if self.rarezas & rareza::ALIMENTACION_INTEL != 0 {
            for _ in 0..20 {
                if self.r.leer8(reg::ALIMENTACION) & alimentacion::ENCENDIDA != 0 {
                    break;
                }
                espera::pausa_us(100);
                self.r.escribir8(reg::ALIMENTACION, v | alimentacion::ENCENDIDA);
            }
        }
        if self.rarezas & rareza::ESPERA_TRAS_ALIMENTAR != 0 {
            espera::pausa_ms(10);
        }
    }
}

impl Anfitrion for Ranura {
    fn nombre(&self) -> String {
        self.nombre.clone()
    }

    fn capacidades(&self) -> Capacidades {
        self.cap
    }

    fn describir(&self) -> Vec<String> {
        let mut v = vec![
            format!("SDHCI versión {}, capacidades {:#010x} {:#010x}", self.version + 1, self.caps, self.caps1),
            format!("reloj {} kHz, {}, {} líneas", self.hz / 1000, self.modo.nombre(), self.ancho.lineas()),
            format!(
                "estado {:#010x}, control {:#04x}, control2 {:#06x}, alimentación {:#04x}",
                self.r.leer32(reg::ESTADO),
                self.r.leer8(reg::CONTROL),
                self.r.leer16(reg::CONTROL2),
                self.r.leer8(reg::ALIMENTACION)
            ),
            format!(
                "datos por {}",
                match &self.movimiento {
                    Movimiento::Registro => "el registro (sin DMA)",
                    Movimiento::Simple => "DMA simple",
                    Movimiento::Listas { forma: Descriptor::Corto, .. } => "ADMA2 de 32 bits",
                    Movimiento::Listas { .. } => "ADMA2 de 64 bits",
                }
            ),
            format!("avisos atendidos: {}", self.interrupciones),
        ];
        if !self.ultimo_error.is_empty() {
            v.push(format!("último error: {}", self.ultimo_error));
        }
        v
    }

    fn dma(&self) -> Option<Dma> {
        self.dma.clone()
    }

    fn encender(&mut self, ventanas: u32) -> Result<(), Fallo> {
        let v = if ventanas & sdmmc::ocr::V330 != 0 && self.caps & cap::V330 != 0 {
            alimentacion::V330
        } else if ventanas & sdmmc::ocr::V300 != 0 && self.caps & cap::V300 != 0 {
            alimentacion::V300
        } else if ventanas & sdmmc::ocr::BAJO != 0 && self.caps & cap::V180 != 0 {
            alimentacion::V180
        } else if self.cap.ocr == sdmmc::ocr::V330 {
            alimentacion::V330
        } else {
            return Err(Fallo::no_soportado("la alimentación que pide la tarjeta"));
        };
        self.poner_alimentacion(v);
        if self.r.leer8(reg::ALIMENTACION) & alimentacion::ENCENDIDA == 0 {
            return Err(Fallo::protocolo(format!("{}: la ranura no enciende", self.nombre)));
        }
        if self.version >= 2 {
            let senal = if self.solo_180 { control2::SENAL_180 } else { 0 };
            self.r.cambiar16(
                reg::CONTROL2,
                control2::MODO_MASCARA | control2::SENAL_180 | control2::FUERZA_MASCARA | control2::AFINAR | control2::AFINADO | control2::PREFIJADOS,
                senal,
            );
        }
        self.r.cambiar8(reg::CONTROL, control::CUATRO | control::OCHO | control::ALTA | control::LUZ, 0);
        self.modo = Modo::Antiguo;
        self.ancho = Ancho::Uno;
        self.programar_avisos();
        Ok(())
    }

    fn apagar(&mut self) -> Result<(), Fallo> {
        self.r.escribir16(reg::RELOJ, 0);
        self.r.escribir8(reg::ALIMENTACION, 0);
        // Las SD de Apollo Lake y Bay Trail tardan en descargarse.
        if matches!(self.aparato_pci, 0x5aca | 0x0f16) && matches!(self.chip, Chip::Intel { .. }) {
            espera::pausa_ms(15);
        }
        self.tarjeta_avisa = false;
        self.reiniciar_todo()
    }

    fn reloj(&mut self, hz: u32) -> Result<u32, Fallo> {
        self.poner_reloj(hz)
    }

    fn ancho(&mut self, ancho: Ancho) -> Result<(), Fallo> {
        let bits = match ancho {
            Ancho::Uno => 0,
            Ancho::Cuatro => control::CUATRO,
            Ancho::Ocho => control::OCHO,
        };
        self.r.cambiar8(reg::CONTROL, control::CUATRO | control::OCHO, bits);
        self.ancho = ancho;
        if self.rarezas & rareza::REINICIAR_TRAS_CAMBIO != 0 {
            self.reiniciar(reinicio::ORDEN | reinicio::DATOS)?;
        }
        Ok(())
    }

    fn modo(&mut self, modo: Modo) -> Result<(), Fallo> {
        if self.rarezas & rareza::SIN_BIT_ALTA == 0 {
            let alta = !matches!(modo, Modo::Antiguo | Modo::Sdr12);
            self.r.cambiar8(reg::CONTROL, control::ALTA, if alta { control::ALTA } else { 0 });
        }
        self.modo = modo;
        if self.version >= 2 {
            // Intel pide la temporización SDR25 también para la alta velocidad.
            let intel = matches!(self.chip, Chip::Intel { .. });
            let bits = match modo {
                Modo::Antiguo | Modo::Sdr12 => control2::SDR12,
                Modo::SdAlta | Modo::MmcAlta if intel => control2::SDR25,
                Modo::SdAlta | Modo::MmcAlta => control2::SDR12,
                Modo::Sdr25 => control2::SDR25,
                Modo::Sdr50 => control2::SDR50,
                Modo::Sdr104 | Modo::Hs200 => control2::SDR104,
                Modo::Ddr50 | Modo::Ddr52 => control2::DDR50,
                Modo::Hs400 | Modo::Hs400Es if self.chip == Chip::Gl9763e => 7,
                Modo::Hs400 | Modo::Hs400Es => control2::HS400,
            };
            // Se cambia con el reloj de la tarjeta parado.
            let andando = self.r.leer16(reg::RELOJ) & reloj::TARJETA != 0;
            self.r.cambiar16(reg::RELOJ, reloj::TARJETA, 0);
            self.r.cambiar16(reg::CONTROL2, control2::MODO_MASCARA, bits);
            if andando {
                let hz = self.pedido_hz;
                self.poner_reloj(hz)?;
            }
        }
        if self.chip == Chip::AmdEmmc {
            // Conserva el punto de muestreo en HS200 y HS400, y prende su DLL.
            let conserva = self.afinado && matches!(modo, Modo::Hs200 | Modo::Hs400);
            self.r.cambiar16(reg::CONTROL2, control2::AFINADO, if conserva { control2::AFINADO } else { 0 });
            if modo == Modo::Hs400 {
                self.amd_dll();
            }
        }
        self.estrobo_mejorado(modo == Modo::Hs400Es);
        if self.rarezas & rareza::REINICIAR_TRAS_CAMBIO != 0 {
            self.reiniciar(reinicio::ORDEN | reinicio::DATOS)?;
        }
        Ok(())
    }

    fn senal(&mut self, senal: Senal) -> Result<(), Fallo> {
        match senal {
            Senal::V330 if self.solo_180 => Err(Fallo::no_soportado("señales a 3,3 V en esta ranura")),
            Senal::V330 => {
                if self.version >= 2 {
                    self.r.cambiar16(reg::CONTROL2, control2::SENAL_180, 0);
                    self.dsm_intel(4);
                    espera::pausa_ms(5);
                    if self.r.leer16(reg::CONTROL2) & control2::SENAL_180 != 0 {
                        return Err(Fallo::protocolo(format!("{}: las señales no volvieron a 3,3 V", self.nombre)));
                    }
                }
                Ok(())
            }
            Senal::V180 => {
                if self.version < 2 {
                    return Err(Fallo::no_soportado("señales a 1,8 V"));
                }
                self.r.cambiar16(reg::CONTROL2, 0, control2::SENAL_180);
                self.dsm_intel(3);
                espera::pausa_ms(self.espera_de_voltaje());
                if self.r.leer16(reg::CONTROL2) & control2::SENAL_180 == 0 {
                    return Err(Fallo::protocolo(format!("{}: el regulador de 1,8 V no quedó estable", self.nombre)));
                }
                Ok(())
            }
            Senal::V120 => Err(Fallo::no_soportado("señales a 1,2 V")),
        }
    }

    fn fuerza(&mut self, tipo: u8) {
        if self.version >= 2 {
            // B = 0x00, A = 0x10, C = 0x20, D = 0x30.
            self.r.cambiar16(reg::CONTROL2, control2::FUERZA_MASCARA, u16::from(tipo & 3) << 4);
        }
    }

    fn ocupada(&mut self) -> Option<bool> {
        Some(self.r.leer32(reg::ESTADO) & estado::DAT0 == 0)
    }

    fn ejecutar(&mut self, comando: &Comando, carga: Carga<'_>) -> Result<[u32; 4], ErrorBus> {
        if self.ausente {
            return Err(ErrorBus::nuevo(Clase::Anfitrion, format!("{}: el controlador no está", self.nombre)));
        }
        if !self.presente() {
            return Err(ErrorBus::nuevo(Clase::SinTarjeta, format!("{}: no hay tarjeta", self.nombre)));
        }
        self.enviar(comando, carga)
    }

    fn afinar(&mut self, indice: u8, modo: Modo, ancho: Ancho) -> Result<(), ErrorBus> {
        // Solo HS200, SDR104 y SDR50 (si el controlador lo pide) se afinan.
        match modo {
            Modo::Hs200 | Modo::Sdr104 => {}
            Modo::Sdr50 if self.caps1 & cap::AFINAR_SDR50 != 0 => {}
            _ => return Ok(()),
        }
        let bytes = if indice == 21 && ancho == Ancho::Ocho { 128 } else { 64 };
        let resultado = match self.chip {
            Chip::Amd if modo == Modo::Hs200 && self.pci.is_some() => self.afinar_amd(indice, bytes),
            Chip::O2(_) => {
                let interno = |f: Fallo| ErrorBus::nuevo(Clase::Anfitrion, f.texto);
                self.o2_antes_de_afinar(modo != Modo::Sdr50).map_err(interno)?;
                let ocho = self.ancho == Ancho::Ocho;
                if ocho {
                    self.r.cambiar8(reg::CONTROL, control::OCHO, control::CUATRO);
                }
                let r = self.afinar_norma(indice, bytes, true);
                if ocho {
                    self.r.cambiar8(reg::CONTROL, control::CUATRO, control::OCHO);
                }
                self.o2_despues_de_afinar();
                let _ = self.reiniciar(reinicio::ORDEN | reinicio::DATOS);
                r
            }
            Chip::Gl9750 => {
                let mut r = self.afinar_norma(indice, bytes, false);
                if r.is_err() {
                    self.gl9750_invertir(true);
                    r = self.afinar_norma(indice, bytes, false);
                }
                r
            }
            _ => self.afinar_norma(indice, bytes, false),
        };
        self.afinado = resultado.is_ok();
        if resultado.is_ok() && matches!(self.chip, Chip::Intel { .. }) {
            let _ = self.reiniciar(reinicio::DATOS);
        }
        resultado
    }

    fn recuperar(&mut self) -> Result<(), Fallo> {
        self.reiniciar(reinicio::ORDEN | reinicio::DATOS)?;
        self.r.escribir32(reg::AVISOS, !(aviso::TARJETA | aviso::INSERCION | aviso::RETIRO));
        Ok(())
    }

    fn presente(&mut self) -> bool {
        if self.ausente {
            return false;
        }
        if !self.cap.extraible {
            return true;
        }
        self.o2_antes_de_detectar();
        let e = self.r.leer32(reg::ESTADO);
        if e == u32::MAX {
            self.ausente = true;
            return false;
        }
        e & estado::TARJETA != 0
    }

    fn protegida(&mut self) -> bool {
        self.cap.extraible && self.r.leer32(reg::ESTADO) & estado::SIN_SEGURO == 0
    }

    fn interrupcion_tarjeta(&mut self, si: bool) {
        self.tarjeta_avisa = si;
        self.programar_avisos();
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Sucesos {
        let s = self.leer_avisos();
        self.origen.confirmar();
        s
    }

    fn revisar(&mut self) -> Sucesos {
        self.leer_avisos()
    }

    fn express(&mut self, senal_120: bool) -> Result<bool, Fallo> {
        self.express_o2(senal_120)
    }

    fn cola_leer(&mut self, d: usize) -> u32 {
        if self.cap.cola && d < 0x100 { self.r.leer32(BASE_COLA + d) } else { u32::MAX }
    }

    fn cola_escribir(&mut self, d: usize, valor: u32) {
        if self.cap.cola && d < 0x100 {
            self.r.escribir32(BASE_COLA + d, valor);
        }
    }

    fn modo_cola(&mut self, si: bool) -> Result<(), Fallo> {
        if !self.cap.cola {
            return Err(Fallo::nuevo(Causa::NoSoportado, "la ranura no tiene motor de cola"));
        }
        if si {
            let forma = match &self.movimiento {
                Movimiento::Listas { forma, .. } => *forma,
                _ => return Err(Fallo::no_soportado("la cola sin ADMA")),
            };
            // ADMA3 en modo de versión 4; si no, ADMA2 del ancho que toque.
            let seleccion = if self.version4 && self.caps1 & 0x0800_0000 != 0 || forma == Descriptor::Largo {
                control::ADMA64
            } else {
                control::ADMA32
            };
            self.r.cambiar8(reg::CONTROL, control::DMA_MASCARA, seleccion);
            self.r.escribir16(reg::BLOQUE, ((FRONTERA_SDMA << 12) as u16) | 512);
            self.r.escribir8(reg::PLAZO, PLAZO_MAXIMO);
            if self.chip == Chip::Gl9763e {
                self.r.escribir16(reg::TRANSFERENCIA, transferencia::VARIOS | transferencia::CONTAR_BLOQUES | transferencia::DMA);
            }
            self.r.escribir32(reg::AVISOS, aviso::CQE | aviso::ERRORES);
            self.cola = true;
            self.programar_avisos();
        } else {
            self.cola = false;
            self.programar_avisos();
            self.reiniciar(reinicio::ORDEN)?;
            self.reiniciar(reinicio::DATOS)?;
        }
        Ok(())
    }

    fn suspender(&mut self) -> Vec<String> {
        self.r.escribir32(reg::AVISOS_SENAL, 0);
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<Vec<String>, Fallo> {
        self.ausente = false;
        self.reiniciar_todo()?;
        self.preparar_chip()?;
        self.consultar_dsm();
        self.programar_avisos();
        Ok(Vec::new())
    }

    fn reposar(&mut self, si: bool) {
        let v = self.r.leer16(reg::RELOJ);
        if si {
            if v & reloj::TARJETA != 0 && !self.tarjeta_avisa {
                self.r.escribir16(reg::RELOJ, v & !reloj::TARJETA);
            }
        } else if v & reloj::INTERNO != 0 && v & reloj::TARJETA == 0 && self.hz != 0 {
            self.r.escribir16(reg::RELOJ, v | reloj::TARJETA);
        }
    }

    fn ausente(&self) -> bool {
        self.ausente
    }
}
