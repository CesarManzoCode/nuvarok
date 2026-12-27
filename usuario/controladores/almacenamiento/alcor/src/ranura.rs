//! La ranura de un lector Alcor vista por el protocolo de las tarjetas.
//!
//! El motor de DMA solo mueve páginas enteras de 4 KiB, una dirección cada
//! vez: lo grande pasa por un búfer propio y lo demás por el registro de datos.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::interfaz::Paquete;
use controlador::espera;
use controlador::pci::{Capacidades as Configuracion, Coherente, Registros, Vectores, capacidades};
use controlador::{Causa, Fallo};
use sdmmc::{Ancho, Anfitrion, Capacidades, Carga, Clase, Comando, ErrorBus, Formato, Modo, Senal, Sucesos};

use crate::registros::*;

const PAGINA_DE_DMA: usize = 4096;
/// Bloques de 512 bytes por orden, como mucho (los del controlador de origen).
const BLOQUES: u32 = 240;
/// Páginas que ocupa la orden más grande; el búfer lleva una más para no
/// repetir dirección entre órdenes.
const PAGINAS: usize = 30;
pub const BYTES_DE_REBOTE: usize = (PAGINAS + 1) * PAGINA_DE_DMA;
const BLOQUE_POR_REGISTRO: usize = 512;
/// Plazo de una orden sin datos cuando no trae el suyo.
const PLAZO_DE_ORDEN_MS: u32 = 1000;
const PLAZO_DE_DATOS_MS: u32 = 10_000;

/// Fuentes del reloj: frecuencia y su código en CLK_SELECT.
const FUENTES: [(u32, u16); 4] =
    [(31_250_000, CLK_31_25_MHZ), (48_000_000, CLK_48_MHZ), (125_000_000, CLK_125_MHZ), (384_000_000, CLK_384_MHZ)];

pub struct Ranura {
    r: Registros,
    aparato: Arc<Aparato>,
    nombre: String,
    id: u16,
    vectores: Arc<Vectores>,
    rebote: Coherente,
    /// Última dirección dada al motor: el AU6621 arranca cuando cambia.
    ultima_direccion: u32,
    /// Avisos leídos y aún no atendidos.
    pendiente: u32,
    encendida: bool,
    hz: u32,
    cortada: bool,
    ausente: bool,
    errores: u32,
    interrupciones: u32,
}

/// Divisor y fuente que dan la mayor frecuencia sin pasar de `hz`.
fn reloj_para(hz: u32) -> Option<(u16, u32)> {
    let mut mejor: Option<(u16, u32)> = None;
    for (fuente, codigo) in FUENTES {
        let divisor = fuente.div_ceil(hz.max(1));
        // El divisor ocupa 8 bits.
        if !(1..=256).contains(&divisor) {
            continue;
        }
        let f = fuente / divisor;
        if mejor.is_none_or(|(_, m)| f > m) {
            mejor = Some((codigo | ((divisor - 1) as u16) << CLK_DIVISOR_DESDE | CLK_ENABLE, f));
        }
    }
    mejor
}

fn tipo_de_respuesta(f: Formato) -> u8 {
    match f {
        Formato::Nada => CMD_NO_RESP,
        Formato::R1 | Formato::R5 | Formato::R6 | Formato::R7 => CMD_6_BYTE_CRC,
        Formato::R1b => CMD_6_BYTE_CRC | CMD_STOP_WAIT_RDY,
        Formato::R2 => CMD_17_BYTE_CRC,
        Formato::R3 | Formato::R4 => CMD_6_BYTE_WO_CRC,
    }
}

impl Ranura {
    pub fn nueva(r: Registros, aparato: Arc<Aparato>, id: u16, vectores: Arc<Vectores>, rebote: Coherente) -> Result<Ranura, Fallo> {
        if rebote.bus() % PAGINA_DE_DMA as u64 != 0 {
            return Err(Fallo::protocolo("el búfer de DMA no empieza en una página de 4 KiB"));
        }
        let mut ranura = Ranura {
            r,
            aparato,
            nombre: format!("Alcor AU{:04x}", id),
            id,
            vectores,
            rebote,
            ultima_direccion: 0,
            pendiente: 0,
            encendida: false,
            hz: 0,
            cortada: false,
            ausente: false,
            errores: 0,
            interrupciones: 0,
        };
        ranura.sin_ahorro_de_enlace()?;
        ranura.arrancar()?;
        Ok(ranura)
    }

    /// Estos lectores fallan con el enlace en L0s o L1: se apagan.
    fn sin_ahorro_de_enlace(&self) -> Result<(), Fallo> {
        let c = Configuracion::de(&self.aparato);
        if let Some(pcie) = c.buscar(capacidades::id::PCIE)? {
            let control = c.leer16(pcie + PCIE_LNKCTL)?;
            if control & PCIE_LNKCTL_ASPMC != 0 {
                c.escribir16(pcie + PCIE_LNKCTL, control & !PCIE_LNKCTL_ASPMC)?;
            }
        }
        Ok(())
    }

    fn poner(&self, registro: usize, quitar: u8, poner: u8) {
        self.r.cambiar8(registro, quitar, poner);
    }

    fn reiniciar_motor(&mut self, cuales: u8) -> Result<(), Fallo> {
        self.r.escribir8(SW_RESET, cuales | BUF_CTRL_RESET);
        let r = &self.r;
        if !espera::hasta(5000, || r.leer8(SW_RESET) & cuales == 0) {
            return Err(Fallo::plazo("que el lector termine de reiniciarse"));
        }
        Ok(())
    }

    /// Deja el lector apagado, detectando tarjetas y avisando. La secuencia es
    /// la del controlador de origen.
    fn arrancar(&mut self) -> Result<(), Fallo> {
        self.r.escribir32(INT_ENABLE, 0);
        self.r.escribir32(MS_INT_ENABLE, 0);
        self.reiniciar_motor(RESET_CMD)?;
        self.r.escribir8(DMA_BOUNDARY, 0);
        self.r.escribir8(ACTIVE_CTRL, SD_CARD);
        self.r.escribir8(BUS_CTRL, BUS_WIDTH_1BIT);
        self.reiniciar_motor(RESET_DATA)?;
        self.r.escribir8(DMA_BOUNDARY, 0);
        self.r.escribir8(INTERFACE_MODE_CTRL, 0);
        self.r.escribir8(PAD_DRIVE0, 0x44);
        self.r.escribir8(PAD_DRIVE1, 0x44);
        self.r.escribir8(PAD_DRIVE2, 0x00);
        self.r.escribir8(DMA_BOUNDARY, u8::from(self.id == 0x6621));
        self.r.escribir8(OUTPUT_ENABLE, 0);
        self.r.escribir8(POWER_CONTROL, 0);
        self.r.escribir8(DETECT_STATUS, DETECT_EN);
        self.r.escribir32(INT_STATUS, self.r.leer32(INT_STATUS));
        self.pendiente = 0;
        self.r.escribir32(INT_ENABLE, INT_DE_ORDEN | INT_DE_TARJETA);
        Ok(())
    }

    fn parar_todo(&mut self) -> Result<(), Fallo> {
        self.r.escribir32(INT_ENABLE, 0);
        let r = self.reiniciar_motor(RESET_CMD | RESET_DATA);
        self.r.escribir8(DETECT_STATUS, 0);
        self.r.escribir8(OUTPUT_ENABLE, 0);
        self.r.escribir8(POWER_CONTROL, 0);
        self.r.escribir8(OPT, 0);
        r
    }

    /// Lee y borra los avisos.
    fn recoger_avisos(&mut self) {
        if self.ausente {
            return;
        }
        let s = self.r.leer32(INT_STATUS);
        if s == u32::MAX {
            self.ausente = true;
        } else if s != 0 {
            self.r.escribir32(INT_STATUS, s);
            self.pendiente |= s;
        }
    }

    /// Espera alguno de los avisos de `quiero`; los errores y el retiro de la
    /// tarjeta cortan la espera. Devuelve los que había de `quiero`.
    fn esperar(&mut self, c: &Comando, quiero: u32, plazo_ms: u32) -> Result<u32, ErrorBus> {
        let cortan = INT_CMD_ERRORES | INT_DATA_ERRORES | INT_CARD_REMOVE | INT_OVER_CURRENT_ERR;
        let llego = espera::hasta(u64::from(plazo_ms) * 1000, || {
            self.recoger_avisos();
            self.ausente || self.pendiente & (quiero | cortan) != 0
        });
        let p = self.pendiente;
        let (clase, causa) = if self.ausente {
            (Clase::Anfitrion, "el lector ya no está")
        } else if p & INT_CARD_REMOVE != 0 {
            (Clase::SinTarjeta, "sacaron la tarjeta")
        } else if p & INT_OVER_CURRENT_ERR != 0 {
            (Clase::Anfitrion, "sobrecorriente en la ranura")
        } else if p & INT_CMD_TIMEOUT_ERR != 0 {
            (Clase::SinRespuesta, "la tarjeta no contestó")
        } else if p & INT_CMD_ERRORES != 0 {
            (Clase::Respuesta, "respuesta dañada")
        } else if p & INT_DATA_TIMEOUT_ERR != 0 {
            (Clase::Plazo, "los datos no llegaron a tiempo")
        } else if p & INT_DATA_ERRORES != 0 {
            (Clase::Datos, "datos dañados")
        } else if !llego {
            (Clase::Plazo, "el lector no terminó")
        } else {
            let llegados = p & quiero;
            self.pendiente &= !llegados;
            return Ok(llegados);
        };
        Err(self.abortar(c, clase, format!("{} (avisos {:#010x})", causa, p)))
    }

    /// Deja el motor listo para la orden siguiente tras un fallo.
    fn abortar(&mut self, c: &Comando, clase: Clase, causa: String) -> ErrorBus {
        self.errores = self.errores.saturating_add(1);
        if self.pendiente & INT_OVER_CURRENT_ERR != 0 {
            self.cortar_por_sobrecorriente();
        }
        let mut texto = format!("CMD{} ({:#010x}): {}", c.indice, c.argumento, causa);
        if !self.ausente
            && let Err(f) = self.reiniciar_motor(RESET_CMD | RESET_DATA)
        {
            texto.push_str("; ");
            texto.push_str(&f.texto);
        }
        // Los avisos de la tarjeta se quedan para quien los atiende.
        self.pendiente &= INT_DE_TARJETA;
        ErrorBus::nuevo(clase, texto)
    }

    fn cortar_por_sobrecorriente(&mut self) {
        self.cortada = true;
        self.encendida = false;
        self.r.escribir8(OUTPUT_ENABLE, 0);
        self.r.escribir8(POWER_CONTROL, 0);
    }

    /// Manda la orden y recoge la respuesta. Los datos, si hay, van después.
    fn orden(&mut self, c: &Comando) -> Result<[u32; 4], ErrorBus> {
        self.pendiente &= INT_DE_TARJETA;
        self.r.escribir8(DATA_XFER_CTRL, 0);
        self.r.escribir8(CMD_OPCODE, 0x40 | c.indice);
        // El argumento y las respuestas van con el byte alto primero.
        self.r.escribir32(CMD_ARG, c.argumento.swap_bytes());
        self.r.escribir8(CMD_XFER_CTRL, tipo_de_respuesta(c.formato) | CMD_START_XFER);
        let plazo = if c.plazo_ms == 0 { PLAZO_DE_ORDEN_MS } else { c.plazo_ms };
        self.esperar(c, INT_CMD_END, plazo)?;
        let mut r = [0u32; 4];
        let palabras = match c.formato {
            Formato::Nada => 0,
            Formato::R2 => 4,
            _ => 1,
        };
        for (v, registro) in r.iter_mut().zip(CMD_RSP).take(palabras) {
            *v = self.r.leer32(registro).swap_bytes();
        }
        Ok(r)
    }

    /// Los datos por el registro, bloque a bloque.
    fn por_registro(&mut self, c: &Comando, carga: Carga<'_>) -> Result<(), ErrorBus> {
        let bloque = usize::from(c.bloque);
        let plazo = c.plazo_ms.max(PLAZO_DE_DATOS_MS);
        let largo = match &carga {
            Carga::Leer(d) => d.len(),
            Carga::Escribir(d) => d.len(),
            _ => 0,
        };
        if bloque == 0 || bloque > BLOQUE_POR_REGISTRO || largo == 0 || largo % bloque != 0 {
            return Err(self.abortar(c, Clase::Anfitrion, format!("{} bytes en bloques de {}", largo, bloque)));
        }
        match carga {
            Carga::Leer(destino) => {
                for trozo in destino.chunks_mut(bloque) {
                    self.r.escribir32(BLOCK_SIZE, bloque as u32);
                    self.r.escribir8(DATA_XFER_CTRL, DATA_START_XFER);
                    self.esperar(c, INT_READ_BUF_RDY, plazo)?;
                    for palabra in trozo.chunks_mut(4) {
                        let v = self.r.leer32(BUFFER).to_le_bytes();
                        for (d, o) in palabra.iter_mut().zip(v) {
                            *d = o;
                        }
                    }
                    self.esperar(c, INT_DATA_END, plazo)?;
                }
            }
            Carga::Escribir(origen) => {
                for trozo in origen.chunks(bloque) {
                    self.r.escribir32(BLOCK_SIZE, bloque as u32);
                    self.r.escribir8(DATA_XFER_CTRL, DATA_WRITE | DATA_START_XFER);
                    self.esperar(c, INT_WRITE_BUF_RDY, plazo)?;
                    for palabra in trozo.chunks(4) {
                        let mut v = [0u8; 4];
                        for (d, o) in v.iter_mut().zip(palabra) {
                            *d = *o;
                        }
                        self.r.escribir32(BUFFER, u32::from_le_bytes(v));
                    }
                    self.esperar(c, INT_DATA_END, plazo)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Los datos por DMA, ya en el búfer propio desde `inicio`: `paginas`
    /// enteras, una dirección por aviso.
    fn por_dma(&mut self, c: &Comando, inicio: usize, paginas: usize, escribe: bool) -> Result<(), ErrorBus> {
        let plazo = c.plazo_ms.max(PLAZO_DE_DATOS_MS);
        controlador::pci::dma::publicar();
        let mut dada = 0;
        self.dar_pagina(inicio, dada);
        dada += 1;
        self.r.escribir32(BLOCK_SIZE, (paginas * PAGINA_DE_DMA) as u32);
        let sentido = if escribe { DATA_WRITE } else { 0 };
        self.r.escribir8(DATA_XFER_CTRL, sentido | DATA_DMA_MODE | DATA_START_XFER);
        loop {
            let llegados = self.esperar(c, INT_DMA_END | INT_DATA_END, plazo)?;
            if llegados & INT_DMA_END != 0 && dada < paginas {
                self.dar_pagina(inicio, dada);
                dada += 1;
            }
            if llegados & INT_DATA_END != 0 {
                break;
            }
        }
        if dada < paginas {
            return Err(self.abortar(c, Clase::Dma, format!("la transferencia acabó en la página {} de {}", dada, paginas)));
        }
        controlador::pci::dma::recoger();
        Ok(())
    }

    fn dar_pagina(&mut self, inicio: usize, n: usize) {
        let direccion = self.rebote.bus_en(inicio + n * PAGINA_DE_DMA) as u32;
        self.r.escribir32(SDMA_ADDR, direccion);
        self.ultima_direccion = direccion;
    }

    /// Desde qué byte del búfer empezar sin repetir la última dirección.
    fn inicio_libre(&self) -> usize {
        if self.rebote.bus() as u32 == self.ultima_direccion { PAGINA_DE_DMA } else { 0 }
    }

    /// El motor de DMA solo sirve con lecturas y escrituras múltiples de páginas
    /// enteras.
    fn cabe_en_dma(c: &Comando, largo: usize) -> bool {
        matches!(c.indice, 18 | 25)
            && c.bloque == 512
            && largo != 0
            && largo % PAGINA_DE_DMA == 0
            && largo <= PAGINAS * PAGINA_DE_DMA
    }

    fn datos(&mut self, c: &Comando, carga: Carga<'_>) -> Result<[u32; 4], ErrorBus> {
        match carga {
            Carga::Nada => self.orden(c),
            Carga::Leer(destino) if Self::cabe_en_dma(c, destino.len()) => {
                let inicio = self.inicio_libre();
                let r = self.orden(c)?;
                self.por_dma(c, inicio, destino.len() / PAGINA_DE_DMA, false)?;
                self.rebote.copiar_de(inicio, destino);
                Ok(r)
            }
            Carga::Escribir(origen) if Self::cabe_en_dma(c, origen.len()) => {
                let inicio = self.inicio_libre();
                self.rebote.copiar_a(inicio, origen);
                let r = self.orden(c)?;
                self.por_dma(c, inicio, origen.len() / PAGINA_DE_DMA, true)?;
                Ok(r)
            }
            Carga::LeerDma(_) | Carga::EscribirDma(_) => {
                Err(ErrorBus::nuevo(Clase::Anfitrion, "este lector no toma la memoria de otro para su DMA"))
            }
            carga => {
                let r = self.orden(c)?;
                self.por_registro(c, carga)?;
                Ok(r)
            }
        }
    }

    fn sucesos(&mut self) -> Sucesos {
        self.recoger_avisos();
        let p = self.pendiente & INT_DE_TARJETA;
        self.pendiente &= !INT_DE_TARJETA;
        let hubo = u32::from(p != 0);
        self.interrupciones = self.interrupciones.saturating_add(hubo);
        if p & INT_OVER_CURRENT_ERR != 0 {
            self.cortar_por_sobrecorriente();
        }
        Sucesos {
            cambio_tarjeta: p & (INT_CARD_INSERT | INT_CARD_REMOVE) != 0,
            interrupciones: hubo,
            ..Sucesos::default()
        }
    }
}

impl Anfitrion for Ranura {
    fn nombre(&self) -> String {
        self.nombre.clone()
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades {
            ocr: sdmmc::ocr::V330,
            reloj_min: 150_000,
            reloj_max: 208_000_000,
            cuatro: true,
            alta: true,
            uhs: sdmmc::uhs::SDR12 | sdmmc::uhs::SDR25 | sdmmc::uhs::SDR50 | sdmmc::uhs::SDR104,
            senal_180: true,
            bloques: BLOQUES,
            cmd12: true,
            cmd23: false,
            extraible: true,
            tipos: sdmmc::tipos::SD | sdmmc::tipos::MMC,
            ..Capacidades::default()
        }
    }

    fn describir(&self) -> Vec<String> {
        vec![
            format!("1aea:{:04x}, reloj {} Hz, interrupción {}", self.id, self.hz, self.vectores.nombre()),
            format!("{} errores de bus, {} avisos de tarjeta", self.errores, self.interrupciones),
            String::from(if self.cortada { "alimentación cortada por sobrecorriente" } else { "sin sobrecorriente" }),
        ]
    }

    fn encender(&mut self, ventanas: u32) -> Result<(), Fallo> {
        if ventanas & sdmmc::ocr::V330 == 0 {
            return Err(Fallo::no_soportado("una alimentación distinta de 3,3 V"));
        }
        if self.cortada {
            return Err(Fallo::protocolo("la ranura cortó por sobrecorriente; saque la tarjeta"));
        }
        // El orden y las pausas importan: es la secuencia del controlador de origen.
        self.r.escribir8(ACTIVE_CTRL, SD_CARD);
        self.r.escribir8(OPT, 0);
        self.r.escribir8(CLK_DELAY, CLK_DELAY_INICIAL);
        self.r.escribir8(BUS_CTRL, BUS_WIDTH_1BIT);
        self.reloj(400_000)?;
        self.r.escribir8(POWER_CONTROL, SD_CARD);
        espera::pausa_ms(20);
        self.reloj(400_000)?;
        self.r.escribir8(OUTPUT_ENABLE, SD_CARD);
        // El reloj del AU6621 no arranca sin tocar la transferencia de datos.
        self.r.escribir8(DATA_XFER_CTRL, DATA_WRITE);
        self.r.escribir8(TIME_OUT_CTRL, PLAZO_DEL_MOTOR);
        espera::pausa_ms(100);
        self.encendida = true;
        Ok(())
    }

    fn apagar(&mut self) -> Result<(), Fallo> {
        if self.ausente {
            return Ok(());
        }
        self.encendida = false;
        self.r.escribir16(CLK_SELECT, 0);
        self.r.escribir8(OUTPUT_ENABLE, 0);
        self.r.escribir8(POWER_CONTROL, 0);
        Ok(())
    }

    fn reloj(&mut self, hz: u32) -> Result<u32, Fallo> {
        if hz == 0 {
            self.r.escribir16(CLK_SELECT, 0);
            self.hz = 0;
            return Ok(0);
        }
        let Some((valor, real)) = reloj_para(hz) else {
            return Err(Fallo::protocolo(format!("el lector no da un reloj de {} Hz", hz)));
        };
        self.r.escribir16(CLK_SELECT, valor);
        self.hz = real;
        Ok(real)
    }

    fn ancho(&mut self, ancho: Ancho) -> Result<(), Fallo> {
        let v = match ancho {
            Ancho::Uno => BUS_WIDTH_1BIT,
            Ancho::Cuatro => BUS_WIDTH_4BIT,
            Ancho::Ocho => return Err(Fallo::no_soportado("ocho líneas en este lector")),
        };
        self.r.escribir8(BUS_CTRL, v);
        Ok(())
    }

    fn modo(&mut self, modo: Modo) -> Result<(), Fallo> {
        match modo {
            Modo::Antiguo => self.poner(CLK_DELAY, CLK_POSITIVE_EDGE_ALL, 0),
            Modo::SdAlta | Modo::MmcAlta | Modo::Sdr12 | Modo::Sdr25 | Modo::Sdr50 | Modo::Sdr104 => {
                self.poner(CLK_DELAY, 0, CLK_POSITIVE_EDGE_ALL)
            }
            Modo::Ddr50 | Modo::Ddr52 | Modo::Hs200 | Modo::Hs400 | Modo::Hs400Es => {
                return Err(Fallo::no_soportado("esa temporización en un lector Alcor"));
            }
        }
        Ok(())
    }

    fn senal(&mut self, senal: Senal) -> Result<(), Fallo> {
        match senal {
            Senal::V330 => self.poner(OPT, OPT_SD_18V, 0),
            Senal::V180 => self.poner(OPT, 0, OPT_SD_18V),
            Senal::V120 => return Err(Fallo::no_soportado("señales a 1,2 V")),
        }
        Ok(())
    }

    fn ocupada(&mut self) -> Option<bool> {
        if self.ausente {
            return None;
        }
        Some(self.r.leer8(DATA_PIN_STATE) & BUS_STAT_DAT_MASK == 0)
    }

    fn ejecutar(&mut self, c: &Comando, carga: Carga<'_>) -> Result<[u32; 4], ErrorBus> {
        if self.ausente {
            return Err(ErrorBus::nuevo(Clase::Anfitrion, "el lector ya no está"));
        }
        if self.cortada {
            return Err(ErrorBus::nuevo(Clase::Anfitrion, "la ranura cortó por sobrecorriente"));
        }
        let r = self.datos(c, carga)?;
        if c.detener && c.bloques > 1 {
            let parar = Comando { indice: 12, argumento: 0, formato: Formato::R1b, bloques: 0, bloque: 0, detener: false, ..*c };
            self.orden(&parar)?;
        }
        Ok(r)
    }

    fn afinar(&mut self, _orden: u8, _modo: Modo, _ancho: Ancho) -> Result<(), ErrorBus> {
        // No se conocen registros de fase en estos lectores: muestrean solos.
        Ok(())
    }

    fn recuperar(&mut self) -> Result<(), Fallo> {
        if self.ausente {
            return Err(Fallo::nuevo(Causa::Ausente, "el lector ya no está"));
        }
        self.pendiente &= INT_DE_TARJETA;
        self.reiniciar_motor(RESET_CMD | RESET_DATA)
    }

    fn presente(&mut self) -> bool {
        if self.ausente {
            return false;
        }
        if self.r.ausente(INT_ENABLE) {
            self.ausente = true;
            return false;
        }
        let hay = self.r.leer8(DETECT_STATUS) & DETECT_STATUS_M == SD_DETECTED;
        if !hay {
            // Sin tarjeta se olvida la sobrecorriente.
            self.cortada = false;
        }
        hay
    }

    fn protegida(&mut self) -> bool {
        !self.ausente && self.r.leer8(INTERFACE_MODE_CTRL) & SD_CARD_WP != 0
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Sucesos {
        let s = self.sucesos();
        // Si no se puede confirmar, el siguiente sondeo lo recoge igual.
        let _ = self.vectores.confirmar(0);
        s
    }

    fn revisar(&mut self) -> Sucesos {
        self.sucesos()
    }

    fn suspender(&mut self) -> Vec<String> {
        if self.ausente {
            return Vec::new();
        }
        self.encendida = false;
        match self.parar_todo() {
            Ok(()) => Vec::new(),
            Err(f) => vec![f.texto],
        }
    }

    fn reanudar(&mut self) -> Result<Vec<String>, Fallo> {
        self.ausente = false;
        self.encendida = false;
        self.cortada = false;
        self.hz = 0;
        self.sin_ahorro_de_enlace()?;
        self.arrancar()?;
        Ok(Vec::new())
    }

    fn ausente(&self) -> bool {
        self.ausente
    }
}
