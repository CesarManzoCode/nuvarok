//! Flujos del controlador, de salida o de captura: un descriptor de flujo con
//! su lista de descriptores de búfer (BDL), un anillo de fragmentos en memoria
//! DMA, el formato PCM y la posición.
//!
//! En salida el anillo se llena con `escribir` y el DMA lo lee en círculo; lo
//! que ya sonó se pone a cero cuanto antes (`actualizar`), así que si la
//! mezcla se atrasa suena silencio y no un eco de lo anterior. En captura el
//! DMA lo escribe en círculo y `leer_nuevo` saca lo que llegó.

use alloc::format;
use alloc::string::String;

use biblioteca as nv;
use nv::tiempo::{Duracion, Instante};

use crate::controlador::Controlador;
use crate::fallo::Fallo;
use crate::memoria_dma::Dma;
use crate::registros::*;

/// Fragmentos del anillo.
const FRAGMENTOS: usize = 8;
/// Fragmentos por segundo: cada uno dura unos 20 ms sea cual sea el formato,
/// así el anillo aguanta unos 160 ms.
const FRAGMENTOS_POR_SEGUNDO: u64 = 50;
/// Desplazamiento del anillo dentro de la memoria del flujo (la BDL ocupa la primera página).
const ANILLO: usize = 4096;
/// Bytes junto a la posición del DMA que no se tocan (lo que el FIFO ya trae,
/// está trayendo o todavía no llevó a memoria).
const GUARDA: u64 = 256;
/// Si la posición no se mueve este tiempo con el flujo corriendo, el flujo está atascado.
const ATASCO_MS: u64 = 150;

/// El campo SDnFMT / formato del conversor para frecuencia, bits y canales.
pub fn formato_hda(frecuencia: u32, bits: u32, canales: u32) -> Option<u16> {
    // (base 44,1 kHz, multiplicador - 1, divisor - 1)
    let (base, mult, div) = match frecuencia {
        8000 => (0, 0, 5),
        11025 => (1, 0, 3),
        16000 => (0, 0, 2),
        22050 => (1, 0, 1),
        32000 => (0, 1, 2),
        44100 => (1, 0, 0),
        48000 => (0, 0, 0),
        88200 => (1, 1, 0),
        96000 => (0, 1, 0),
        176400 => (1, 3, 0),
        192000 => (0, 3, 0),
        _ => return None,
    };
    let b = match bits {
        8 => 0,
        16 => 1,
        20 => 2,
        24 => 3,
        32 => 4,
        _ => return None,
    };
    if !(1..=16).contains(&canales) {
        return None;
    }
    Some((base << 14) | (mult << 11) | (div << 8) | (b << 4) | (canales as u16 - 1))
}

pub struct FlujoHw {
    /// Índice global del descriptor de flujo.
    pub sd: usize,
    /// Etiqueta de flujo (1..=15) que se pone en el conversor.
    pub etiqueta: u8,
    dma: Dma,
    pub bytes_bufer: usize,
    pub bytes_fragmento: usize,
    pub formato: u16,
    pub bytes_cuadro: usize,
    /// El DMA escribe el anillo (entrada) en lugar de leerlo.
    pub captura: bool,
    /// Puntero absoluto de escritura del anillo (incluye el silencio insertado).
    escritos: u64,
    /// Bytes que pasaron por el DMA en total.
    pub reproducidos: u64,
    /// En captura, hasta dónde (absoluto) se sacó.
    leidos: u64,
    /// Hasta dónde (absoluto) lo ya sonado quedó en cero o reemplazado.
    limpiado: u64,
    ultimo_lpib: u32,
    pub corriendo: bool,
    /// Veces que el DMA alcanzó a la escritura (la mezcla llegó tarde).
    pub vacios: u64,
    pub silencio_insertado: u64,
    ultimo_avance: Instante,
    pub inicio: Option<Instante>,
    /// El flujo se detuvo solo por esta causa; se informa en la próxima petición.
    pub averia: Option<Fallo>,
    /// Corrimiento del anillo: el byte absoluto `n` está en la posición
    /// `(n + desfase) % bytes_bufer`. Tras un reinicio del controlador el DMA
    /// vuelve a empezar en 0 y `realinear` lo hace coincidir con lo que falta
    /// por sonar sin tocar los contadores que ve el cliente.
    desfase: u64,
    /// El controlador perdió su configuración con el flujo corriendo; espera
    /// a `REANUDADO` para volver a programarlo.
    pub interrumpido: bool,
    /// Se detuvo para dormir (`SUSPENDIENDO`); `REANUDADO` lo vuelve a arrancar.
    pub pausado: bool,
}

impl FlujoHw {
    /// Arma el descriptor `sd`: memoria DMA, BDL, formato y reinicio del flujo. No lo echa a andar.
    pub fn armar(ctl: &mut Controlador, sd: usize, formato: u16, bytes_cuadro: usize, bytes_por_segundo: u64, captura: bool) -> Result<FlujoHw, Fallo> {
        // La etiqueta no se repite dentro de cada sentido: los de entrada
        // cuentan los suyos (y después los bidireccionales usados de entrada).
        let etiqueta = if sd < ctl.iss {
            sd + 1
        } else if sd < ctl.iss + ctl.oss {
            sd - ctl.iss + 1
        } else {
            sd - ctl.oss + 1
        } as u8;
        if etiqueta > 15 {
            return Err(Fallo::hardware(format!("el descriptor de flujo {} pide la etiqueta {} y solo hay 15", sd, etiqueta)));
        }
        // Fragmentos que son múltiplos de 128 bytes y de un cuadro entero.
        let unidad = lcm(bytes_cuadro.max(1), 128);
        let fragmento = ((bytes_por_segundo / FRAGMENTOS_POR_SEGUNDO) as usize / unidad).max(1) * unidad;
        let bufer = fragmento * FRAGMENTOS;
        let dma = Dma::nueva(&ctl.dominio, ANILLO + bufer, "flujo de audio")?;
        if !ctl.dma64 && (dma.bus() + (ANILLO + bufer) as u64) >> 32 != 0 {
            return Err(Fallo::hardware(format!(
                "GCAP dice que el controlador no hace DMA de 64 bits y la memoria del flujo quedó en la dirección de bus {:#x}",
                dma.bus()
            )));
        }
        // BDL: una entrada de 16 bytes por fragmento, con interrupción al completarse.
        for i in 0..FRAGMENTOS {
            let dir = dma.bus() + (ANILLO + i * fragmento) as u64;
            let mut e = [0u8; 16];
            e[..8].copy_from_slice(&dir.to_le_bytes());
            e[8..12].copy_from_slice(&(fragmento as u32).to_le_bytes());
            e[12..16].copy_from_slice(&1u32.to_le_bytes());
            dma.escribir(i * 16, &e);
        }
        let r = ctl.sd(sd);
        // Reinicio del flujo.
        ctl.w8(r + SD_CTL, sdctl::SRST);
        if !ctl.esperar(2_000, |c| c.r8(r + SD_CTL) & sdctl::SRST != 0) {
            return Err(Fallo::hardware(format!("flujo {}: SDCTL = {:#04x} tras SRST = 1; no entra en reinicio en 2 ms", sd, ctl.r8(r + SD_CTL))));
        }
        ctl.w8(r + SD_CTL, 0);
        if !ctl.esperar(2_000, |c| c.r8(r + SD_CTL) & sdctl::SRST == 0) {
            return Err(Fallo::hardware(format!("flujo {}: SDCTL = {:#04x} tras SRST = 0; no sale del reinicio en 2 ms", sd, ctl.r8(r + SD_CTL))));
        }
        ctl.w8(r + SD_CTL_FLUJO, etiqueta << 4);
        ctl.w8(r + SD_STS, sdsts::BCIS | sdsts::FIFOE | sdsts::DESE);
        ctl.w32(r + SD_CBL, bufer as u32);
        ctl.w16(r + SD_LVI, (FRAGMENTOS - 1) as u16);
        ctl.w16(r + SD_FMT, formato);
        ctl.w32(r + SD_BDPL, dma.bus() as u32);
        ctl.w32(r + SD_BDPU, (dma.bus() >> 32) as u32);
        let ahora = Instante::ahora();
        Ok(FlujoHw {
            sd,
            etiqueta,
            dma,
            bytes_bufer: bufer,
            bytes_fragmento: fragmento,
            formato,
            bytes_cuadro,
            captura,
            escritos: 0,
            reproducidos: 0,
            leidos: 0,
            limpiado: 0,
            ultimo_lpib: 0,
            corriendo: false,
            vacios: 0,
            silencio_insertado: 0,
            ultimo_avance: ahora,
            inicio: None,
            averia: None,
            desfase: 0,
            interrumpido: false,
            pausado: false,
        })
    }

    /// Vuelve a programar el descriptor de flujo tras un reinicio del
    /// controlador: reinicio del flujo, etiqueta, tamaño del anillo, formato y
    /// la BDL, que sigue en la memoria de DMA que ya tenía. No lo echa a andar.
    pub fn reprogramar(&mut self, ctl: &mut Controlador) -> Result<(), Fallo> {
        let sd = self.sd;
        let r = ctl.sd(sd);
        ctl.w8(r + SD_CTL, sdctl::SRST);
        if !ctl.esperar(2_000, |c| c.r8(r + SD_CTL) & sdctl::SRST != 0) {
            return Err(Fallo::hardware(format!("flujo {}: SDCTL = {:#04x} tras SRST = 1 al reanudar; no entra en reinicio en 2 ms", sd, ctl.r8(r + SD_CTL))));
        }
        ctl.w8(r + SD_CTL, 0);
        if !ctl.esperar(2_000, |c| c.r8(r + SD_CTL) & sdctl::SRST == 0) {
            return Err(Fallo::hardware(format!("flujo {}: SDCTL = {:#04x} tras SRST = 0 al reanudar; no sale del reinicio en 2 ms", sd, ctl.r8(r + SD_CTL))));
        }
        ctl.w8(r + SD_CTL_FLUJO, self.etiqueta << 4);
        ctl.w8(r + SD_STS, sdsts::BCIS | sdsts::FIFOE | sdsts::DESE);
        ctl.w32(r + SD_CBL, self.bytes_bufer as u32);
        ctl.w16(r + SD_LVI, (FRAGMENTOS - 1) as u16);
        ctl.w16(r + SD_FMT, self.formato);
        ctl.w32(r + SD_BDPL, self.dma.bus() as u32);
        ctl.w32(r + SD_BDPU, (self.dma.bus() >> 32) as u32);
        self.corriendo = false;
        self.ultimo_lpib = 0;
        Ok(())
    }

    /// Después de reprogramar: pone lo que falta por sonar al comienzo del
    /// anillo (donde el DMA empieza de nuevo) y ajusta `desfase`; los
    /// contadores que ve el cliente (`aceptados`, `reproducidos`) siguen igual.
    pub fn realinear(&mut self) {
        let bufer = self.bytes_bufer as u64;
        if self.captura {
            // Lo que no se sacó se perdió con el reinicio.
            self.desfase = (bufer - self.reproducidos % bufer) % bufer;
            self.leidos = self.reproducidos;
            self.ultimo_lpib = 0;
            return;
        }
        let pendientes = (self.escritos - self.reproducidos.min(self.escritos)).min(bufer) as usize;
        let mut copia = alloc::vec![0u8; pendientes];
        if pendientes > 0 {
            let pos = ((self.reproducidos + self.desfase) % bufer) as usize;
            let primero = pendientes.min(self.bytes_bufer - pos);
            self.dma.leer(ANILLO + pos, &mut copia[..primero]);
            if primero < pendientes {
                self.dma.leer(ANILLO, &mut copia[primero..]);
            }
        }
        self.dma.poner_cero(ANILLO, self.bytes_bufer);
        self.desfase = (bufer - self.reproducidos % bufer) % bufer;
        if pendientes > 0 {
            self.dma.escribir(ANILLO, &copia);
        }
        self.limpiado = self.reproducidos;
        self.ultimo_lpib = 0;
    }

    /// Hasta dónde (absoluto) se ha escrito.
    pub fn escritos(&self) -> u64 {
        self.escritos
    }

    /// Bytes que caben ahora en el anillo (cuadros enteros).
    pub fn libres(&self) -> usize {
        let ocupados = self.escritos - self.reproducidos.min(self.escritos);
        let guarda = if self.corriendo { GUARDA } else { 0 };
        let libre = (self.bytes_bufer as u64).saturating_sub(ocupados).saturating_sub(guarda) as usize;
        libre / self.bytes_cuadro * self.bytes_cuadro
    }

    /// Cuánto se escribió y todavía no sonó.
    pub fn pendientes(&self) -> u64 {
        self.escritos.saturating_sub(self.reproducidos)
    }

    /// Copia al anillo cuantas muestras quepan; devuelve los bytes copiados.
    pub fn escribir(&mut self, datos: &[u8]) -> usize {
        let n = datos.len().min(self.libres()) / self.bytes_cuadro * self.bytes_cuadro;
        if n == 0 {
            return 0;
        }
        let pos = ((self.escritos + self.desfase) % self.bytes_bufer as u64) as usize;
        let primero = n.min(self.bytes_bufer - pos);
        self.dma.escribir(ANILLO + pos, &datos[..primero]);
        if primero < n {
            self.dma.escribir(ANILLO, &datos[primero..n]);
        }
        self.escritos += n as u64;
        // Lo que se pisó ya no es viejo.
        self.limpiado = self.limpiado.max(self.escritos.saturating_sub(self.bytes_bufer as u64));
        n
    }

    /// Echa a andar el DMA.
    pub fn iniciar(&mut self, ctl: &mut Controlador) {
        if self.corriendo {
            return;
        }
        let r = ctl.sd(self.sd);
        ctl.w8(r + SD_STS, sdsts::BCIS | sdsts::FIFOE | sdsts::DESE);
        let mascara = ctl.mascara_flujos | (1 << self.sd);
        ctl.fijar_mascara_flujos(mascara);
        ctl.w8(r + SD_CTL, sdctl::RUN | sdctl::IOCE | sdctl::FEIE | sdctl::DEIE);
        self.corriendo = true;
        // Recién reiniciado el flujo vale 0; si solo se detuvo (dormir), el
        // controlador sigue donde iba.
        self.ultimo_lpib = ctl.r32(r + SD_LPIB) % self.bytes_bufer as u32;
        let ahora = Instante::ahora();
        self.ultimo_avance = ahora;
        self.inicio = Some(ahora);
    }

    /// En captura, agrega a `destino` lo que el DMA trajo desde la última vez
    /// (cuadros enteros). Devuelve los bytes que ya se habían pisado.
    pub fn leer_nuevo(&mut self, destino: &mut alloc::vec::Vec<u8>) -> u64 {
        let bufer = self.bytes_bufer as u64;
        let cuadro = self.bytes_cuadro as u64;
        let hasta = self.reproducidos.saturating_sub(GUARDA) / cuadro * cuadro;
        let mut perdidos = 0;
        let tope = (bufer - GUARDA) / cuadro * cuadro;
        if hasta.saturating_sub(self.leidos) > tope {
            perdidos = hasta - self.leidos - tope;
            self.leidos = hasta - tope;
        }
        let n = hasta.saturating_sub(self.leidos) as usize;
        if n > 0 {
            let inicio = destino.len();
            destino.resize(inicio + n, 0);
            let pos = ((self.leidos + self.desfase) % bufer) as usize;
            let primero = n.min(self.bytes_bufer - pos);
            self.dma.leer(ANILLO + pos, &mut destino[inicio..inicio + primero]);
            if primero < n {
                self.dma.leer(ANILLO, &mut destino[inicio + primero..]);
            }
            self.leidos += n as u64;
        }
        perdidos
    }

    /// Lee la posición del DMA, cuenta los vacíos, limpia lo sonado y detecta
    /// si el DMA no avanza.
    pub fn actualizar(&mut self, ctl: &mut Controlador) {
        if !self.corriendo {
            return;
        }
        let r = ctl.sd(self.sd);
        let bufer = self.bytes_bufer as u32;
        // Con `RUN` apagado y el flujo corriendo, el controlador perdió su
        // configuración (dormir, hibernar): su posición ya no vale. Si el
        // servicio oye `REANUDADO`, espera a que vuelvan a programarlo.
        if ctl.r8(r + SD_CTL) & sdctl::RUN == 0 && ctl.oye_energia {
            self.interrumpido = true;
            self.ultimo_avance = Instante::ahora();
            return;
        }
        let lpib = ctl.r32(r + SD_LPIB) % bufer;
        let avance = (lpib + bufer - self.ultimo_lpib) % bufer;
        self.ultimo_lpib = lpib;
        let ahora = Instante::ahora();
        if avance > 0 {
            self.reproducidos += u64::from(avance);
            self.ultimo_avance = ahora;
        } else if ahora.duracion_desde(self.ultimo_avance) >= Duracion::desde_ms(ATASCO_MS) && self.averia.is_none() {
            let estado = ctl.r8(r + SD_STS);
            let control = ctl.r8(r + SD_CTL);
            let fifos = ctl.r16(r + SD_FIFOS);
            self.averia = Some(Fallo::hardware(format!(
                "el DMA del flujo {} no avanza desde hace {} ms: SDLPIB = {}, SDCTL = {:#04x}, SDSTS = {:#04x}, SDFIFOS = {}, SDFMT = {:#06x}, SDCBL = {}, transferidos = {} bytes, escritos = {} bytes",
                self.sd, ATASCO_MS, lpib, control, estado, fifos, ctl.r16(r + SD_FMT), ctl.r32(r + SD_CBL), self.reproducidos, self.escritos
            )));
            self.detener(ctl);
            return;
        }
        if self.captura {
            return;
        }
        if self.reproducidos > self.escritos {
            self.vacios += 1;
            nv::medir::contador("sonido.vacios", self.vacios);
            self.silencio_insertado += self.reproducidos - self.escritos;
            // Se sigue escribiendo delante del DMA y en un límite de cuadro:
            // la posición del DMA puede caer en medio de uno.
            let cuadro = self.bytes_cuadro as u64;
            self.escritos = (self.reproducidos + GUARDA).div_ceil(cuadro) * cuadro;
        }
        // Lo sonado, detrás de la guarda, vuelve a cero.
        let objetivo = self.reproducidos.saturating_sub(GUARDA);
        if objetivo > self.limpiado {
            let desde = self.limpiado.max(objetivo.saturating_sub(self.bytes_bufer as u64));
            let mut falta = (objetivo - desde) as usize;
            let mut pos = ((desde + self.desfase) % self.bytes_bufer as u64) as usize;
            while falta > 0 {
                let n = falta.min(self.bytes_bufer - pos);
                self.dma.poner_cero(ANILLO + pos, n);
                falta -= n;
                pos = 0;
            }
            self.limpiado = objetivo;
        }
    }

    /// Detiene el DMA y deja el flujo en reinicio.
    pub fn detener(&mut self, ctl: &mut Controlador) {
        let r = ctl.sd(self.sd);
        let control = ctl.r8(r + SD_CTL);
        ctl.w8(r + SD_CTL, control & !(sdctl::RUN | sdctl::IOCE | sdctl::FEIE | sdctl::DEIE));
        ctl.esperar(2_000, |c| c.r8(r + SD_CTL) & sdctl::RUN == 0);
        let mascara = ctl.mascara_flujos & !(1 << self.sd);
        ctl.fijar_mascara_flujos(mascara);
        self.corriendo = false;
    }

    /// Reinicia el descriptor para que no quede ni la dirección de la memoria.
    pub fn soltar(&mut self, ctl: &mut Controlador) {
        if self.corriendo {
            self.detener(ctl);
        }
        let r = ctl.sd(self.sd);
        ctl.w8(r + SD_CTL, sdctl::SRST);
        ctl.esperar(2_000, |c| c.r8(r + SD_CTL) & sdctl::SRST != 0);
        ctl.w8(r + SD_CTL, 0);
        ctl.esperar(2_000, |c| c.r8(r + SD_CTL) & sdctl::SRST == 0);
        ctl.w32(r + SD_BDPL, 0);
        ctl.w32(r + SD_BDPU, 0);
    }

    pub fn descripcion(&self) -> String {
        format!(
            "descriptor {} {} (etiqueta {}): formato {:#06x}, anillo de {} bytes en {} fragmentos de {}, DMA en la dirección de bus {:#x}",
            self.sd, if self.captura { "de captura" } else { "de salida" }, self.etiqueta, self.formato, self.bytes_bufer, FRAGMENTOS, self.bytes_fragmento, self.dma.bus()
        )
    }
}

fn lcm(a: usize, b: usize) -> usize {
    let (mut x, mut y) = (a, b);
    while y != 0 {
        (x, y) = (y, x % y);
    }
    a / x * b
}
