//! La capa física LP de la BCM4312 (14e4:4315): 802.11b/g en 2,4 GHz con la
//! radio 2062, revisiones 0 y 1 de la capa. brcmsmac no la trae; las tablas, las
//! direcciones y el orden de los pasos salen de lo que se sabe del aparato por
//! b43 y sus especificaciones de ingeniería inversa.
//!
//! La potencia de envío la fija el equipo (no hay control por el detector) y el
//! conmutador de antena se gobierna con las tablas de búsqueda según la placa.

mod calibraciones;
mod radio;
pub mod tablas;

use alloc::format;

use controlador::{Fallo, espera};

use crate::d11::{CANAL, D11, VERSION_FISICA, anfitrion, shm};
use crate::sprom::{Sprom, placa_con};

/// La puerta de las tablas de esta capa: dirección, palabra alta y baja.
pub(super) const PUERTA: (u16, u16, u16) = (0x0455, 0x0457, 0x0456);
pub(super) const T_VARIOS: u16 = 0;
const T_POTENCIA: u16 = 10;
const T_AJUSTES: u16 = 11;
pub(super) const T_GANANCIA_RX: u16 = 12;
const T_GANANCIA_RX_BIS: u16 = 13;

const TIPO: u16 = 5;
const RADIO_2062: u16 = 0x2062;
/// El bit que pide lectura a la radio 2062.
const LECTURA: u16 = 0x0100;
/// El modelo (PCI) de la placa de referencia de Broadcom.
const PLACA_DE_REFERENCIA: u16 = 0x048A;

/// Más banderas de la placa (las de la segunda palabra y una de la primera).
const AMPLIFICADOR_FUERTE: u16 = 0x2000;
const SIN_AMPLIFICADOR: u16 = 0x0001;
const RSSI_INVERTIDA: u16 = 0x0002;
const REFERENCIA_PROPIA: u16 = 0x0004;
const BLUETOOTH_Y_FRONTAL: u16 = 0x0040;

// ChipCommon: los reguladores y los recursos de la unidad de energía.
const REGULADOR_DIRECCION: u32 = 0x658;
const RECURSOS_MINIMOS: u32 = 0x618;
/// El recurso del regulador de referencia del amplificador en la BCM4312.
const RECURSO_REFERENCIA: u32 = 1 << 2;

/// Las tablas de búsqueda del conmutador.
const BUSQUEDA: [u16; 8] = [0x044E, 0x044F, 0x04BB, 0x04BC, 0x04C7, 0x04C8, 0x04C9, 0x04CA];

/// Las escrituras de la banda base que no dependen de la placa:
/// (registro, lo que se conserva, lo que se pone).
const PRIMERAS: [(u16, u16, u16); 22] = [
    (0x0439, 0xF7FF, 0),
    (0x043A, 0, 0),
    (0x043B, 0, 0),
    (0x044C, 0, 0),
    (0x04B0, 0, 0),
    (0x0439, 0xFFFF, 0x0004),
    (0x0417, 0xFF00, 0x0078),
    (0x0420, 0x83FF, 0x5800),
    (0x0470, 0, 0x0016),
    (0x0436, 0xFFF8, 0x0004),
    (0x0425, 0x00FF, 0x5400),
    (0x0423, 0x00FF, 0x2400),
    (0x0424, 0x00FF, 0x2100),
    (0x0425, 0xFF00, 0x0006),
    (0x04AE, 0xFFFE, 0),
    (0x0420, 0xFFE0, 0x0005),
    (0x0420, 0xFC1F, 0x0180),
    (0x0420, 0x83FF, 0x3C00),
    (0x0427, 0xFFF0, 0x0005),
    (0x0431, 0xFFC0, 0x001A),
    (0x0432, 0xFF00, 0x00B3),
    (0x0432, 0x00FF, 0xAD00),
];

#[derive(Clone)]
pub struct PlacaLp {
    banderas: u16,
    banderas_altas: u16,
    /// El modelo de la placa según PCI.
    modelo: u16,
    /// Aislación entre envío y recepción.
    aislacion: u16,
    /// El filtro de recepción que lleva la placa.
    filtro_rx: u16,
    desvio_rx: u16,
    /// Cómo leer el detector de señal.
    rssi: u16,
}

impl PlacaLp {
    pub fn de(s: &Sprom, modelo: u16) -> Result<PlacaLp, Fallo> {
        if !(8..=9).contains(&s.revision) {
            return Err(Fallo::no_soportado(&format!("la capa LP con una SPROM de revisión {}", s.revision)));
        }
        let detector = s.palabra(0xA4);
        Ok(PlacaLp {
            banderas: s.banderas,
            banderas_altas: s.banderas_altas,
            modelo,
            aislacion: s.palabra(0xA8) & 0x00FF,
            filtro_rx: (detector & 0x1800) >> 11,
            desvio_rx: s.palabra(0xAC) & 0x00FF,
            rssi: (detector & 0x000F) | (detector & 0x00F0),
        })
    }
}

pub struct FisicaLp {
    placa: PlacaLp,
    pub rev: u8,
    pub radio_rev: u8,
    pub canal: u8,
    encendida: bool,
    /// El resultado de la calibración RC, que se conserva entre reinicios.
    rc: Option<u8>,
    antena: Option<u8>,
    segundos: u32,
}

impl FisicaLp {
    pub fn nueva(d: &D11, placa: PlacaLp) -> Result<FisicaLp, Fallo> {
        let v = d.r16(VERSION_FISICA);
        let (tipo, rev) = ((v >> 8) & 0xF, (v & 0xFF) as u8);
        if tipo != TIPO {
            return Err(Fallo::protocolo(format!("se esperaba la capa LP y la versión de la capa es {v:#06x}")));
        }
        if rev > 1 {
            return Err(Fallo::no_soportado(&format!("la capa física LP de revisión {rev}: están escritas la 0 y la 1")));
        }
        let id = d.id_de_radio();
        let (radio, radio_rev) = (((id >> 12) & 0xFFFF) as u16, (id >> 28) as u8);
        if radio != RADIO_2062 {
            return Err(Fallo::no_soportado(&format!("la radio {radio:#06x} con la capa física LP (se conoce la 2062)")));
        }
        d.lectura_radio.set(LECTURA);
        Ok(FisicaLp { placa, rev, radio_rev, canal: 1, encendida: false, rc: None, antena: None, segundos: 0 })
    }

    pub fn iniciar(&mut self, d: &D11, canal: u8) -> Result<(), Fallo> {
        frecuencia(canal)?;
        d.detener()?;
        let r = self.iniciar_detenida(d, canal);
        d.soltar();
        r
    }

    fn iniciar_detenida(&mut self, d: &D11, canal: u8) -> Result<(), Fallo> {
        // La parte analógica y la radio, encendidas.
        d.fis_y(0x043B, 0xFFF8);
        interruptor(d, true);
        self.tablas(d)?;
        self.banda_base(d)?;

        // La radio cuelga del bus de cuatro hilos.
        d.fis_o(0x04A2, 0x0002);
        espera::pausa_us(1);
        d.fis_y(0x04A2, !0x0002);
        espera::pausa_us(1);
        radio::iniciar(d, self.rev);
        self.encendida = true;

        match self.rc {
            Some(rc) => radio::poner_rc(d, self.rev, rc),
            None => {
                self.cambiar(d, 7)?;
                self.rc = calibraciones::rc(d);
                if let Some(rc) = self.rc {
                    radio::poner_rc(d, self.rev, rc);
                }
            }
        }
        self.cambiar(d, canal)?;
        calibraciones::potencia_de_partida(d);
        self.poner_antena(d);
        self.calibrar(d);
        Ok(())
    }

    fn tablas(&self, d: &D11) -> Result<(), Fallo> {
        for (id, datos) in &tablas::ESTATICAS {
            match datos {
                super::Datos::B(t) => d.poner_tabla8(PUERTA, *id, 0, t),
                super::Datos::M(t) => d.poner_tabla16(PUERTA, *id, 0, t),
                super::Datos::L(t) => d.poner_tabla32(PUERTA, *id, 0, t),
            }
        }
        let recepcion = if self.rev == 0 { &tablas::GANANCIA_RX_0 } else { &tablas::GANANCIA_RX_1 };
        d.poner_tabla16(PUERTA, T_GANANCIA_RX_BIS, 0, recepcion);
        d.poner_tabla16(PUERTA, T_GANANCIA_RX, 0, recepcion);

        let sin = self.placa.banderas_altas & SIN_AMPLIFICADOR != 0 || self.placa.banderas & AMPLIFICADOR_FUERTE != 0;
        let envio = match (self.rev, sin) {
            (0, true) => &tablas::ENVIO_SIN_AMPLIFICADOR_0,
            (0, false) => &tablas::ENVIO_2G_0,
            (_, true) => &tablas::ENVIO_SIN_AMPLIFICADOR_1,
            (_, false) => &tablas::ENVIO_2G_1,
        };
        for (i, &[gm, pga, pad, dac, multiplicador]) in (0u16..).zip(envio) {
            let ganancia = u32::from(pad) << 11 | u32::from(pga) << 7 | u32::from(gm) << 4 | u32::from(dac);
            d.poner_tabla32(PUERTA, T_POTENCIA, 0x00C0 + i, &[ganancia]);
            d.poner_tabla32(PUERTA, T_POTENCIA, 0x0140 + i, &[u32::from(multiplicador) << 20]);
        }
        self.ganancias_por_aislacion(d);
        Ok(())
    }

    /// Las tres primeras entradas de las tablas de ganancia llevan la
    /// aislación de la placa.
    fn ganancias_por_aislacion(&self, d: &D11) {
        let primera = (((i32::from(self.placa.aislacion) - 26) / 12) << 12) as u16;
        let v = [primera, primera.wrapping_add(0x1000), primera.wrapping_add(0x2000)];
        d.poner_tabla16(PUERTA, T_GANANCIA_RX_BIS, 0, &v);
        d.poner_tabla16(PUERTA, T_GANANCIA_RX, 0, &v);
    }

    fn banda_base(&self, d: &D11) -> Result<(), Fallo> {
        let PlacaLp { banderas, banderas_altas, .. } = self.placa;
        for (reg, deja, pone) in PRIMERAS {
            d.fis_ms(reg, deja, pone);
        }
        d.fis_ms(0x0434, 0xFF00, self.placa.desvio_rx);

        let frontal = banderas & placa_con::MODULO_FRONTAL != 0;
        let propia = frontal && banderas_altas & REFERENCIA_PROPIA != 0;
        if propia {
            d.cc_indirecto(REGULADOR_DIRECCION, 0, !(0x3F << 21), 0x28 << 21)?;
            d.cc_ms(RECURSOS_MINIMOS, !0, RECURSO_REFERENCIA)?;
        } else {
            d.cc_ms(RECURSOS_MINIMOS, !RECURSO_REFERENCIA, 0)?;
        }
        if !propia {
            d.fis_ms(0x04AC, 0xFFCF, 0x0020);
        } else if self.rev == 0 {
            d.fis_ms(0x04AC, 0xFFCF, 0x0010);
        }
        d.poner_tabla16(PUERTA, T_AJUSTES, 7, &[if propia { 60 } else { 100 }]);

        d.pon_fis(0x043D, 0xA000 | self.placa.rssi);
        let pendiente = if banderas_altas & RSSI_INVERTIDA != 0 { 0x0AAA } else { 0x02AA };
        d.fis_ms(0x043E, 0xF000, pendiente);
        d.poner_tabla16(PUERTA, T_AJUSTES, 1, &[24]);
        d.fis_ms(0x04AE, 0xFFF9, self.placa.filtro_rx << 1);

        // Cada registro de búsqueda lleva dos campos de seis bits.
        let busqueda: &[u16] = if self.rev == 1 && banderas_altas & BLUETOOTH_Y_FRONTAL != 0 {
            &[0x090A, 0x0B0A, 0x040A, 0x0B0A, 0x090A, 0x0B0A, 0x090A, 0x0B0A]
        } else if self.placa.modelo == PLACA_DE_REFERENCIA || (self.rev == 0 && frontal) {
            &[0x0401, 0x0501, 0x0802, 0x0A02]
        } else if self.rev == 1 || frontal {
            &[0x0804, 0x0C04, 0x0102, 0x0302]
        } else {
            &[0x090A, 0x0B0A, 0x0506, 0x0706]
        };
        for (&reg, &v) in BUSQUEDA.iter().zip(busqueda) {
            d.fis_ms(reg, 0xC0C0, v);
        }
        if self.rev == 1 && banderas_altas & REFERENCIA_PROPIA != 0 {
            for i in 0..4 {
                let v = d.fis(BUSQUEDA[i]);
                d.pon_fis(BUSQUEDA[i + 4], v);
            }
        }

        // Lo propio de 2,4 GHz.
        d.fis_o(0x0448, 0x8000);
        d.fis_o(0x0410, 0x0040);
        d.fis_ms(0x0416, 0x00FF, 0xA400);
        d.fis_ms(0x0410, 0xF0FF, 0x0B00);
        d.fis_ms(0x0030, 0xFFF8, 0x0007);
        d.fis_ms(0x042F, 0xFFF8, 0x0003);
        d.fis_ms(0x042F, 0xFFC7, 0x0020);
        d.fis_y(0x041A, 0x00FF);

        if self.rev == 1 {
            let v = (d.fis(0x0420) & 0x03E0) >> 5;
            d.pon_fis(0x04C3, v | v << 5);
            let v = (d.fis(0x0427) & 0x1F00) >> 8;
            d.pon_fis(0x04C4, v | v << 5);
            let v = d.fis(0x0425);
            d.pon_fis(0x04C5, (v & 0x00FF) | v << 8);
        }
        Ok(())
    }

    /// Cambia de canal avisando al microcódigo.
    pub fn sintonizar(&mut self, d: &D11, canal: u8) -> Result<(), Fallo> {
        frecuencia(canal)?;
        d.detener()?;
        let r = self.cambiar(d, canal);
        if r.is_ok() {
            self.calibrar(d);
        }
        d.soltar();
        r
    }

    fn cambiar(&mut self, d: &D11, canal: u8) -> Result<(), Fallo> {
        let mhz = frecuencia(canal)?;
        d.escribir_compartida(shm::CANAL, u16::from(canal));
        radio::sintonizar(d, canal, mhz)?;
        // El filtro angosto del canal 14.
        d.fis_ms(0x0448, 0xFCFF, u16::from(canal == 14) << 9);
        if self.rev == 1
            && let Some(rc) = self.rc
        {
            radio::poner_rc(d, self.rev, rc);
        }
        self.ganancias_por_aislacion(d);
        d.w16(CANAL, u16::from(canal));
        self.canal = canal;
        Ok(())
    }

    /// La compensación I/Q del canal, con la MAC detenida.
    fn calibrar(&self, d: &D11) {
        // El Bluetooth de la placa calla mientras se mide.
        d.w16(0x06B4, 0x0003);
        d.w16(0x06B8, 0x00FF);
        let modo = calibraciones::apagar_control_de_potencia(d);
        calibraciones::iq_de_recepcion(d, self.canal);
        calibraciones::poner_control_de_potencia(d, modo);
    }

    pub fn radio(&mut self, d: &D11, encender: bool) -> Result<(), Fallo> {
        if encender == self.encendida {
            return Ok(());
        }
        d.detener()?;
        interruptor(d, encender);
        self.encendida = encender;
        d.soltar();
        if encender {
            self.sintonizar(d, self.canal)?;
        }
        Ok(())
    }

    /// `None`: diversidad entre las dos antenas.
    pub fn antena_de_recepcion(&mut self, d: &D11, antena: Option<u8>) {
        self.antena = antena;
        self.poner_antena(d);
    }

    fn poner_antena(&self, d: &D11) {
        let v = self.antena.map_or(3, |a| u16::from(a & 1));
        d.bandera(anfitrion::AYUDA_ANTENAS, false);
        d.fis_ms(0x0410, 0xFFFD, v & 0x2);
        d.fis_ms(0x0410, 0xFFFE, v & 0x1);
        d.bandera(anfitrion::AYUDA_ANTENAS, true);
    }

    /// La potencia recibida en dBm. `estado` son las palabras que el
    /// microcódigo anota de la capa física.
    pub fn senal(&self, estado: &[u16; 6]) -> i8 {
        let jssi = i32::from(estado[1] as u8);
        let ajuste = if estado[0] & 0x4000 != 0 { 109 } else { 83 };
        ((jssi - 11) * 103 / 64 - ajuste).clamp(-127, 0) as i8
    }

    pub fn segundo(&mut self, d: &D11) -> Result<(), Fallo> {
        self.segundos = self.segundos.wrapping_add(1);
        if self.encendida && self.segundos.is_multiple_of(60) {
            d.detener()?;
            self.calibrar(d);
            d.soltar();
        }
        Ok(())
    }

    pub fn ajustar_potencia(&mut self, _d: &D11, dbm: Option<i8>) -> Result<(), Fallo> {
        match dbm {
            None => Ok(()),
            Some(_) => Err(Fallo::no_soportado("elegir la potencia de envío con la capa LP")),
        }
    }
}

/// El interruptor de la radio por las imposiciones de la capa.
fn interruptor(d: &D11, encender: bool) {
    if encender {
        d.fis_y(0x044C, 0xE0FF);
        d.fis_y(0x04B0, 0xFFE7);
    } else {
        d.fis_y(0x044D, 0xE0FF);
        d.fis_o(0x044C, 0x1F00);
        d.fis_y(0x04B1, 0xFCFF);
        d.fis_o(0x04B0, 0x0018);
    }
}

fn frecuencia(canal: u8) -> Result<u16, Fallo> {
    match canal {
        1..=13 => Ok(2407 + 5 * u16::from(canal)),
        14 => Ok(2484),
        _ => Err(Fallo::no_soportado(&format!("el canal {canal}: la capa LP va del 1 al 14"))),
    }
}
