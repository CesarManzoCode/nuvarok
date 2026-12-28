//! La capa física G con la radio 2050: su puesta en marcha, el cambio de canal,
//! las ganancias y las antenas. Las calibraciones van aparte: la del oscilador
//! (`lo`), la del indicador de señal (`nrssi`), la de la potencia (`potencia`) y
//! la de la propia radio (`radio`).
//!
//! Las secuencias de registros son las que pide el hardware, con los nombres y
//! valores que de él se conocen.

mod ajustes;
mod lo;
mod nrssi;
mod ruido;
mod potencia;
mod radio;
mod tablas;

use alloc::format;

use controlador::{Fallo, espera};

use crate::d11::{CANAL, CANAL_EXT, D11, FISICA_0, RADIO_ALTO, RADIO_BAJO, RADIO_CONTROL, VERSION_FISICA, anfitrion, shm};
use crate::sprom::placa_con;

pub use potencia::Atenuacion;

// Registros de la capa física: los de CCK en 0, los de OFDM en 0x400 y los
// propios de la G en 0x800.
const ITSSI: u16 = 0x0029;
const ADIV: u16 = 0x0427;
const CRS0: u16 = 0x0429;
const ANTDWELL: u16 = 0x042B;
const ENCORE: u16 = 0x0449;
const OFDM61: u16 = 0x0461;
const OFDM9B: u16 = 0x049B;
const ANTWRSETT: u16 = 0x048C;
const DIVSRCHGAINBACK: u16 = 0x04AD;
const OTABLECTL: u16 = 0x0472;
const OTABLEI: u16 = 0x0473;
const OTABLEQ: u16 = 0x0474;
const BBANDCFG: u16 = 0x0401;
const CLASSCTL: u16 = 0x0802;
const GTABCTL: u16 = 0x0803;
const GTABDATA: u16 = 0x0804;
const LO_MASK: u16 = 0x080F;
const LO_CTL: u16 = 0x0810;
const RFOVER: u16 = 0x0811;
const RFOVERVAL: u16 = 0x0812;
const ANALOGOVER: u16 = 0x0814;
const ANALOGOVERVAL: u16 = 0x0815;
const PGACTL: u16 = 0x0015;
const LO_LEAKAGE: u16 = 0x002D;
const SYNCCTL: u16 = 0x0035;
const DACCTL: u16 = 0x0060;

// Registros del MAC que la capa física toca.
const PHY_RADIO: usize = 0x3E2;
const PHY_3E4: usize = 0x3E4;
const PHY_3EC: usize = 0x3EC;

const RADIO_2050: u16 = 0x2050;
const FABRICANTE_BROADCOM: u16 = 0x14E4;
const PLACA_BU4306: u16 = 0x0416;
const PLACA_BCM4309G: u16 = 0x0421;

/// El código de sintetizador (MHz sobre 2400) de los canales 1 a 14.
const CANALES: [u16; 14] = [12, 17, 22, 27, 32, 37, 42, 47, 52, 57, 62, 67, 72, 84];

/// Lo que la placa dice de sí misma y cambia la calibración.
#[derive(Clone)]
pub struct PlacaG {
    pub fabricante: u16,
    pub modelo: u16,
    pub revision: u16,
    pub chip: u32,
    pub encapsulado: u8,
    pub banderas: u16,
    pub japon: bool,
    pub pa: [i16; 3],
    pub tssi_reposo: i8,
    /// En cuartos de dBm.
    pub potencia_maxima: u8,
}

pub struct FisicaG {
    placa: PlacaG,
    pub rev: u8,
    /// La revisión de la parte analógica.
    pub analog: u8,
    pub radio_rev: u8,
    gmode: bool,
    pub canal: u8,
    atenuacion: Atenuacion,
    control_tx: u8,
    delta: (i32, i32),
    tssi_medio: Option<u8>,
    tssi: potencia::Tssi,
    senales: nrssi::Senales,
    ruido: ruido::Ruido,
    oscilador: lo::Oscilador,
    valor_de_radio: Option<u16>,
    /// Última dirección escrita en las tablas OFDM, para no repetirla.
    tabla: Option<u16>,
    apagada: Option<(u16, u16)>,
    pub encendida: bool,
    /// Segundos desde el arranque, para envejecer las calibraciones.
    segundos: u32,
}

impl FisicaG {
    /// Comprueba que la capa física y la radio sean las que se manejan.
    pub fn nueva(d: &D11, placa: PlacaG) -> Result<FisicaG, Fallo> {
        let v = d.r16(VERSION_FISICA);
        let analog = (v >> 12) as u8;
        let tipo = ((v >> 8) & 0x0F) as u8;
        let rev = (v & 0x00FF) as u8;
        if tipo != 2 {
            let nombre = match tipo {
                1 => "B",
                4 | 9 => "N",
                5 => "LP",
                7 => "HT",
                8 => "LCN",
                _ => "desconocida",
            };
            return Err(Fallo::no_soportado(&format!(
                "la capa física {nombre} (tipo {tipo}, revisión {rev}): solo está escrita la G"
            )));
        }
        if !matches!(rev, 1 | 2 | 6..=9) {
            return Err(Fallo::no_soportado(&format!("la capa física G de revisión {rev}")));
        }
        d.w16(RADIO_CONTROL, 1);
        let bajo = d.r16(RADIO_BAJO);
        d.w16(RADIO_CONTROL, 1);
        let id = u32::from(bajo) | u32::from(d.r16(RADIO_ALTO)) << 16;
        let radio = ((id >> 12) & 0xFFFF) as u16;
        let radio_rev = (id >> 28) as u8;
        if radio != RADIO_2050 {
            return Err(Fallo::no_soportado(&format!("la radio {radio:#06x} con la capa física G (se conoce la 2050)")));
        }
        let tssi = potencia::Tssi::de(&placa)?;
        let mut f = FisicaG {
            placa,
            rev,
            analog,
            radio_rev,
            gmode: true,
            canal: 1,
            atenuacion: Atenuacion { bb: 0, rf: 0, mezclador: false },
            control_tx: 0,
            delta: (0, 0),
            tssi_medio: None,
            tssi,
            senales: nrssi::Senales::nuevas(),
            ruido: ruido::Ruido::default(),
            oscilador: lo::Oscilador::nuevo(),
            valor_de_radio: None,
            tabla: None,
            apagada: None,
            encendida: false,
            segundos: 0,
        };
        f.atenuacion = f.atenuacion_de_partida();
        Ok(f)
    }

    fn con(&self, bandera: u16) -> bool {
        self.placa.banderas & bandera != 0
    }

    /// Hay lazo interno de ganancia para medir.
    fn hay_lazo(&self) -> bool {
        self.rev > 1 || self.gmode
    }

    fn magnifica_envio(&self) -> bool {
        self.rev >= 2 && self.radio_rev == 8
    }

    // --- Antes de cargar el microcódigo ---

    /// La revisión 1 necesita una primera pasada en modo B.
    pub fn preparar(&mut self, d: &D11) -> Result<(), Fallo> {
        if self.rev == 1 {
            self.gmode = false;
            d.reiniciar_nucleo(false)?;
            self.iniciar_g(d)?;
            self.gmode = true;
            d.reiniciar_nucleo(true)?;
        }
        Ok(())
    }

    /// Con el microcódigo corriendo: enciende la radio, inicia la capa física y
    /// queda en el canal pedido.
    pub fn iniciar(&mut self, d: &D11, canal: u8) -> Result<(), Fallo> {
        self.encendida = false;
        self.radio(d, true)?;
        self.iniciar_g(d)?;
        self.sintonizar(d, canal)
    }

    /// Cambia de canal avisando al microcódigo.
    pub fn sintonizar(&mut self, d: &D11, canal: u8) -> Result<(), Fallo> {
        if !(1..=14).contains(&canal) {
            return Err(Fallo::no_soportado(&format!("el canal {canal}: la capa G va del 1 al 14")));
        }
        // Primero el código, para que no salgan tramas fantasma.
        d.escribir_compartida(shm::CANAL, u16::from(canal));
        self.cambiar_canal(d, canal, false);
        espera::pausa_ms(8);
        Ok(())
    }

    fn codigo_de(canal: u8) -> u16 {
        CANALES.get(usize::from(canal.saturating_sub(1))).copied().unwrap_or(CANALES[0])
    }

    fn cambiar_canal(&mut self, d: &D11, canal: u8, despertar_sintetizador: bool) {
        if despertar_sintetizador {
            self.arranque_del_sintetizador(d, canal);
        }
        d.w16(CANAL, Self::codigo_de(canal));
        if canal == 14 {
            d.bandera(anfitrion::ACPR, !self.placa.japon);
            d.ms16(CANAL_EXT, !0, 1 << 11);
        } else {
            d.ms16(CANAL_EXT, 0xF7BF, 0);
        }
        self.canal = canal;
    }

    /// Las radios anteriores a la revisión 6 necesitan pasar por otro canal
    /// para que el sintetizador enganche.
    fn arranque_del_sintetizador(&self, d: &D11, canal: u8) {
        if self.radio_rev >= 6 {
            return;
        }
        d.w16(CANAL, Self::codigo_de(if canal <= 10 { canal + 4 } else { 1 }));
        espera::pausa_ms(1);
        d.w16(CANAL, Self::codigo_de(canal));
    }

    // --- El interruptor de la radio ---

    pub fn radio(&mut self, d: &D11, encender: bool) -> Result<(), Fallo> {
        if encender == self.encendida {
            return Ok(());
        }
        d.detener()?;
        if encender {
            d.pon_fis(PGACTL, 0x8000);
            d.pon_fis(PGACTL, 0xCC00);
            d.pon_fis(PGACTL, if self.gmode { 0x00C0 } else { 0 });
            if let Some((sobre, valor)) = self.apagada.take() {
                d.pon_fis(RFOVER, sobre);
                d.pon_fis(RFOVERVAL, valor);
            }
            let canal = self.canal;
            self.cambiar_canal(d, 6, true);
            self.cambiar_canal(d, canal, false);
        } else {
            let sobre = d.fis(RFOVER);
            let valor = d.fis(RFOVERVAL);
            self.apagada = Some((sobre, valor));
            d.pon_fis(RFOVER, sobre | 0x008C);
            d.pon_fis(RFOVERVAL, valor & 0xFF73);
        }
        self.encendida = encender;
        d.soltar();
        Ok(())
    }

    // --- Antenas y señal ---

    /// `None`: diversidad entre las dos.
    pub fn antena_de_recepcion(&mut self, d: &D11, antena: Option<u8>) {
        let diversidad = antena.is_none();
        let valor = u16::from(antena.map_or(3, |a| a & 1));
        d.bandera(anfitrion::AYUDA_ANTENAS, false);
        d.fis_ms(BBANDCFG, !0x0180, valor << 7);
        if diversidad {
            d.fis_y(ANTDWELL, !0x0100);
        }
        d.fis_ms(ANTWRSETT, !0x2000, if diversidad { 0x2000 } else { 0 });
        if self.rev >= 2 {
            d.fis_o(OFDM61, 0x0010);
            d.fis_ms(DIVSRCHGAINBACK, 0xFF00, 0x15);
            if self.rev == 2 {
                d.pon_fis(ADIV, 8);
            } else {
                d.fis_ms(ADIV, 0xFF00, 8);
            }
        }
        if self.rev >= 6 {
            d.pon_fis(OFDM9B, 0xDC);
        }
        d.bandera(anfitrion::AYUDA_ANTENAS, true);
    }

    /// La potencia recibida en dBm a partir de lo que anota el microcódigo.
    pub fn senal(&self, jssi: u8, ofdm: bool, tr: bool) -> i8 {
        let v = if ofdm {
            let mut t = i32::from(jssi as i8);
            t = t * 73 / 64;
            t + if tr { 25 } else { -3 }
        } else {
            let t = if self.con(placa_con::RSSI) {
                (31 - i32::from(self.senales.tabla[usize::from(jssi.min(63))])) * -131 / 128 - 57
            } else {
                (31 - i32::from(jssi)) * -149 / 128 - 68
            };
            t + if tr { 25 } else { 0 }
        };
        v.clamp(-127, 0) as i8
    }

    // --- Cada segundo ---

    pub fn segundo(&mut self, d: &D11) -> Result<(), Fallo> {
        self.segundos = self.segundos.wrapping_add(1);
        if !self.encendida {
            return Ok(());
        }
        self.muestrear_ruido(d);
        if self.segundos.is_multiple_of(15) {
            d.detener()?;
            self.oscilador_al_dia(d)?;
            d.soltar();
        }
        if self.segundos.is_multiple_of(60) && self.con(placa_con::RSSI) {
            d.detener()?;
            self.pendiente_de_senal(d)?;
            if self.radio_rev == 8 {
                let canal = self.canal;
                self.sintonizar(d, if canal >= 8 { 1 } else { 13 })?;
                self.sintonizar(d, canal)?;
            }
            d.soltar();
        }
        Ok(())
    }

    // --- Tablas ---

    fn direccion_de_tabla(&mut self, d: &D11, direccion: u16) {
        // El chip avanza solo tras cada escritura.
        if self.tabla != Some(direccion.wrapping_sub(1)) {
            d.pon_fis(OTABLECTL, direccion);
        }
        self.tabla = Some(direccion);
    }

    fn tabla_ofdm(&mut self, d: &D11, tabla: u16, en: u16, valor: u16) {
        self.direccion_de_tabla(d, tabla.wrapping_add(en));
        d.pon_fis(OTABLEI, valor);
    }

    fn tabla_ofdm_32(&mut self, d: &D11, tabla: u16, en: u16, valor: u32) {
        self.direccion_de_tabla(d, tabla.wrapping_add(en));
        d.pon_fis(OTABLEI, valor as u16);
        d.pon_fis(OTABLEQ, (valor >> 16) as u16);
    }

    fn tabla_g(&self, d: &D11, direccion: u16, valor: u16) {
        d.pon_fis(GTABCTL, direccion);
        d.pon_fis(GTABDATA, valor);
    }

    // --- La trama de prueba ---

    /// Manda al aire una trama de relleno, para que los detectores midan.
    fn trama_de_prueba(&self, d: &D11) {
        for (i, v) in [0x000B_846Eu32, 0x00D4_0000, 0, 0x0100_0000, 0].into_iter().enumerate() {
            d.plantilla(i as u16 * 4, v);
        }
        d.w16(0x568, 0x0000);
        d.w16(0x7C0, if d.rev() < 11 { 0x0000 } else { 0x0100 });
        d.w16(0x50C, 0x0040);
        d.w16(0x508, 0x0000);
        d.w16(0x50A, 0x0000);
        d.w16(0x54C, 0x0000);
        d.w16(0x56A, 0x0014);
        d.w16(0x568, 0x0826);
        d.w16(0x500, 0x0000);
        d.w16(0x502, 0x0030);
        let _ = d.r16(0x502);
        if self.radio_rev <= 5 {
            d.pon_rad(0x0051, 0x0017);
        }
        espera::hasta(2_500, || d.r16(0x50E) & 0x0080 != 0);
        espera::hasta(100, || d.r16(0x50E) & 0x0400 != 0);
        espera::hasta(250, || d.r16(0x690) & 0x0100 == 0);
        if self.radio_rev <= 5 {
            d.pon_rad(0x0051, 0x0037);
        }
    }

    // --- La puesta en marcha ---

    fn iniciar_g(&mut self, d: &D11) -> Result<(), Fallo> {
        self.tabla = None;
        // Lo medido antes del reinicio no sirve después.
        self.senales = nrssi::Senales::nuevas();
        self.ruido = ruido::Ruido::default();
        self.oscilador = lo::Oscilador::nuevo();
        self.tssi.olvidar();
        self.valor_de_radio = None;
        if self.rev == 1 {
            self.base_1(d)?;
        } else {
            self.base_2(d)?;
        }
        if self.rev >= 2 || self.gmode {
            if self.rev >= 6 {
                if d.fis(ENCORE) & 0x0200 != 0 {
                    d.fis_o(ENCORE, 0x0010);
                } else {
                    d.fis_y(ENCORE, !0x1010);
                }
            }
            self.ajustes(d);
            if self.con(placa_con::AMPLIFICADOR) {
                d.fis_ms(0x046E, 0xE000, 0x03CF);
            }
        }
        if self.rev >= 2 {
            d.pon_fis(ANALOGOVER, 0);
            d.pon_fis(ANALOGOVERVAL, 0);
        }
        if self.rev == 2 {
            d.pon_fis(RFOVER, 0);
            d.pon_fis(PGACTL, 0x00C0);
        }
        if self.rev > 5 {
            d.pon_fis(RFOVER, 0x0400);
            d.pon_fis(PGACTL, 0x00C0);
        }
        if self.gmode || self.rev >= 2 {
            let version = d.fis(0x0400) & 0x00FF;
            if version == 3 || version == 5 {
                d.pon_fis(0x04C2, 0x1816);
                d.pon_fis(0x04C3, 0x8006);
            }
            if version == 5 {
                d.fis_ms(0x04CC, 0x00FF, 0x1F00);
            }
        }
        if (self.rev <= 2 && self.gmode) || self.rev >= 2 {
            d.pon_fis(0x047E, 0x0078);
        }
        if self.radio_rev == 8 {
            d.fis_o(0x0801, 0x0080);
            d.fis_o(0x043E, 0x0004);
        }
        if self.hay_lazo() {
            self.ganancia_del_lazo(d);
        }
        if self.radio_rev != 8 {
            match self.valor_de_radio {
                Some(v) => d.pon_rad(0x0078, v),
                None => self.valor_de_radio = Some(self.iniciar_radio(d)),
            }
        }
        let (sesgo, magnitud) = self.oscilador.sesgo();
        if self.magnifica_envio() {
            d.pon_rad(0x0052, (d.rad(0x0052) & 0xFF00) | sesgo | magnitud);
        } else {
            d.rad_ms(0x0052, 0xFFF0, sesgo);
        }
        if self.rev >= 6 {
            d.fis_ms(0x0036, 0x0FFF, sesgo << 12);
        }
        d.pon_fis(0x002E, if self.con(placa_con::AMPLIFICADOR) { 0x8075 } else { 0x807F });
        d.pon_fis(0x002F, if self.rev < 2 { 0x0101 } else { 0x0202 });
        if self.gmode || self.rev >= 2 {
            self.aplicar_oscilador(d)?;
            d.pon_fis(LO_MASK, 0x8078);
        }
        if !self.con(placa_con::RSSI) {
            self.correr_tabla_de_senal(d, -1);
            self.umbral_de_senal(d);
        } else if self.gmode || self.rev >= 2 {
            if self.senales.medidas() {
                self.umbral_de_senal(d);
            } else {
                self.pendiente_de_senal(d)?;
            }
        }
        if self.radio_rev == 8 {
            d.pon_fis(0x0805, 0x3230);
        }
        self.iniciar_potencia(d)?;
        if self.placa.chip == 0x4306 && self.placa.encapsulado == 2 {
            d.fis_y(CRS0, 0xBFFF);
            d.fis_y(0x04C3, 0x7FFF);
        }
        Ok(())
    }

    /// La parte común con la capa B, en la revisión 1.
    fn base_1(&mut self, d: &D11) -> Result<(), Fallo> {
        if self.analog == 1 {
            d.rad_o(0x007A, 0x0050);
        }
        if self.placa.fabricante != FABRICANTE_BROADCOM && self.placa.modelo != PLACA_BU4306 {
            for (i, reg) in (0x00A8u16..0x00C7).enumerate() {
                d.pon_fis(reg, 0x2120u16.wrapping_add(0x0202 * i as u16));
            }
        }
        d.fis_ms(0x0035, 0xF0FF, 0x0700);
        d.pon_fis(0x0038, 0x0667);
        if self.gmode || self.rev >= 2 {
            d.rad_o(0x007A, 0x0020);
            d.rad_o(0x0051, 0x0004);
            d.w16(PHY_RADIO, 0);
            d.fis_o(CLASSCTL, 0x0100);
            d.fis_o(ANTDWELL, 0x2000);
            d.pon_fis(0x001C, 0x186A);
            d.fis_ms(0x0013, 0x00FF, 0x1900);
            d.fis_ms(0x0035, 0xFFC0, 0x0064);
            d.fis_ms(0x005D, 0xFF80, 0x000A);
        }
        if self.analog == 1 {
            for (reg, v) in [(0x26, 0xCE00), (0x21, 0x3763), (0x22, 0x1BC3), (0x23, 0x06F9), (0x24, 0x037E)] {
                d.pon_fis(reg, v);
            }
        } else {
            d.pon_fis(0x0026, 0xCC00);
        }
        d.pon_fis(0x0030, 0x00C6);
        d.w16(PHY_3EC, 0x3F22);
        d.pon_fis(0x0020, if self.analog == 1 { 0x3E1C } else { 0x301C });
        if self.analog == 0 {
            d.w16(PHY_3E4, 0x3000);
        }
        let canal = self.canal;
        self.cambiar_canal(d, 7, false);
        for (reg, v) in [(0x50, 0x20), (0x50, 0x23), (0x50, 0x20), (0x5A, 0x70), (0x5B, 0x7B), (0x5C, 0xB0)] {
            d.pon_rad(reg, v);
        }
        d.rad_o(0x007A, 0x0007);
        self.cambiar_canal(d, canal, false);
        d.pon_fis(0x0014, 0x0080);
        d.pon_fis(0x0032, 0x00CA);
        d.pon_fis(0x002A, 0x88A3);
        self.poner_atenuacion(d, self.atenuacion, self.control_tx)?;
        d.pon_rad(0x005D, 0x000D);
        d.w16(PHY_3E4, (d.r16(PHY_3E4) & 0xFFC0) | 0x0004);
        Ok(())
    }

    /// La parte común con la capa B, desde la revisión 2.
    fn base_2(&mut self, d: &D11) -> Result<(), Fallo> {
        d.pon_fis(0x003E, 0x817A);
        d.rad_o(0x007A, 0x0058);
        if matches!(self.radio_rev, 4 | 5) {
            let valores =
                [(0x51, 0x37), (0x52, 0x70), (0x53, 0xB3), (0x54, 0x9B), (0x5A, 0x88), (0x5B, 0x88), (0x5D, 0x88), (0x5E, 0x88), (0x7D, 0x88)];
            for (reg, v) in valores {
                d.pon_rad(reg, v);
            }
            d.bandera(0x0200, true);
        }
        if self.radio_rev == 8 {
            let valores = [(0x51, 0x00), (0x52, 0x40), (0x53, 0xB7), (0x54, 0x98), (0x5A, 0x88), (0x5B, 0x6B), (0x5C, 0x0F)];
            for (reg, v) in valores {
                d.pon_rad(reg, v);
            }
            let (a, b) = if self.con(placa_con::IQ_ALTERNA) { (0xFA, 0xD8) } else { (0xF5, 0xB8) };
            for (reg, v) in [(0x5D, a), (0x5E, b), (0x73, 0x03), (0x7D, 0xA8), (0x7C, 0x01), (0x7E, 0x08)] {
                d.pon_rad(reg, v);
            }
        }
        for i in 0..16u16 {
            d.pon_fis(0x0088 + i, 0x1E1F - 0x0202 * i);
            d.pon_fis(0x0098 + i, 0x3E3F - 0x0202 * i);
        }
        for i in 0..32u16 {
            d.pon_fis(0x00A8 + i, (0x2120 + 0x0202 * i) & 0x3F3F);
        }
        d.rad_o(0x007A, 0x0020);
        d.rad_o(0x0051, 0x0004);
        d.fis_o(CLASSCTL, 0x0100);
        d.fis_o(ANTDWELL, 0x2000);
        d.pon_fis(0x005B, 0);
        d.pon_fis(0x005C, 0);
        let canal = self.canal;
        self.cambiar_canal(d, if canal >= 8 { 1 } else { 13 }, false);
        d.pon_rad(0x0050, 0x0020);
        d.pon_rad(0x0050, 0x0023);
        espera::pausa_us(40);
        if self.radio_rev < 6 || self.radio_rev == 8 {
            d.rad_o(0x007C, 0x0002);
            d.pon_rad(0x0050, 0x0020);
        }
        if self.radio_rev <= 2 {
            for (reg, v) in [(0x50, 0x20), (0x5A, 0x70), (0x5B, 0x7B), (0x5C, 0xB0)] {
                d.pon_rad(reg, v);
            }
        }
        d.rad_ms(0x007A, 0x00F8, 0x0007);
        self.cambiar_canal(d, canal, false);
        d.pon_fis(0x0014, 0x0200);
        d.pon_fis(0x002A, if self.radio_rev >= 6 { 0x88C2 } else { 0x8AC0 });
        d.pon_fis(0x0038, 0x0668);
        self.poner_atenuacion(d, self.atenuacion, self.control_tx)?;
        if matches!(self.radio_rev, 4 | 5) {
            d.fis_ms(0x005D, 0xFF80, 0x0003);
        }
        if self.radio_rev <= 2 {
            d.pon_rad(0x005D, 0x000D);
        }
        if self.analog == 4 {
            d.w16(PHY_3E4, 9);
            d.fis_y(0x0061, 0x0FFF);
        } else {
            d.fis_ms(0x0002, 0xFFC0, 0x0004);
        }
        d.w16(FISICA_0, 0);
        Ok(())
    }
}
