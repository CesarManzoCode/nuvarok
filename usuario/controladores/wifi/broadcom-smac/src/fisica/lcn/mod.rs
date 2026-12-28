//! La capa física LCN (revisión 1) con la radio 2064: la de la BCM4313. Los
//! registros y las secuencias son los que usa brcmsmac (licencia ISC); las
//! tablas están en `tablas.rs`.

mod calibraciones;
mod potencia;
mod tablas;

use alloc::format;

use controlador::{Fallo, espera};

use crate::d11::{D11, shm};
use crate::fisica::Datos;
use crate::sprom::{Sprom, placa_con};

const TIPO: u16 = 8;
const RADIO_2064: u16 = 0x2064;
/// El bit con que se lee un registro de la radio 2064.
const LECTURA: u16 = 0x200;
/// El cristal de la 4313, en Hz.
const CRISTAL: u32 = 20_000_000;
/// La puerta de las tablas de esta capa: dirección, palabra alta y baja.
const PUERTA: (u16, u16, u16) = (0x455, 0x457, 0x456);

/// Banderas de la placa, con las 16 altas detrás de las bajas.
const EPA: u32 = 0x0000_0800;
const SIN_AMPLIFICADOR: u32 = 0x0001_0000;
const BLUETOOTH_EPA: u32 = 0x0040_0000;

/// Identificadores de tabla.
const T_IQLOCAL: u16 = 0;
const T_SECUENCIA_RF: u16 = 8;
const T_CONMUTADOR: u16 = 15;
const T_PAPD: u16 = 24;

/// Lo que la SPROM dice de la placa y esta capa necesita.
#[derive(Clone)]
pub struct PlacaLcn {
    banderas: u32,
    revision: u16,
    /// b0, b1 y a1 de la curva del detector de potencia.
    pa: [i16; 3],
    /// Potencia máxima de cada tasa en cuartos de dBm: 4 CCK, 8 OFDM y MCS 0 a 7.
    maximas: [u8; 20],
    rssi_vf: u16,
    rssi_vc: u16,
    rssi_gs: u16,
    temperatura_de_fabrica: u16,
    potencia_medida: i32,
    pendiente_de_temperatura: u8,
    correccion_de_temperatura: u8,
    opcion_de_temperatura: u8,
}

impl PlacaLcn {
    pub fn de(s: &Sprom) -> Result<PlacaLcn, Fallo> {
        if !(8..=11).contains(&s.revision) {
            return Err(Fallo::no_soportado(&format!("la capa LCN con una SPROM de revisión {}", s.revision)));
        }
        let banderas = u32::from(s.banderas) | u32::from(s.banderas_altas) << 16;
        let maxima = s.potencia_maxima;
        let menos = |pasos: u16| maxima.saturating_sub((pasos & 0xF) as u8 * 2);
        let cck = s.palabra(0x140);
        let ofdm = u32::from(s.palabra(0x142)) | u32::from(s.palabra(0x144)) << 16;
        let mcs = if cck == 0 { u32::from(s.palabra(0x152)) | u32::from(s.palabra(0x154)) << 16 } else { 0 };
        let mut maximas = [maxima; 20];
        for (i, m) in maximas.iter_mut().enumerate() {
            *m = match i {
                0..=3 if cck != 0 => menos(cck >> (4 * i)),
                0..=3 => maxima,
                4..=11 => menos((ofdm >> (4 * (i - 4))) as u16),
                _ => menos((mcs >> (4 * (i - 12))) as u16),
            };
        }
        let rssi = s.palabra(0xA4);
        let temperatura = s.palabra(0xB4);
        let correccion = s.palabra(0xB6);
        Ok(PlacaLcn {
            banderas,
            revision: s.revision_de_placa,
            pa: s.pa,
            maximas,
            rssi_vf: rssi & 0xF,
            rssi_vc: (rssi >> 4) & 0xF,
            rssi_gs: (rssi >> 8) & 0x7,
            temperatura_de_fabrica: temperatura & 0x1FF,
            potencia_medida: i32::from((temperatura >> 9) as u8),
            pendiente_de_temperatura: correccion as u8,
            correccion_de_temperatura: (correccion >> 10) as u8,
            opcion_de_temperatura: ((correccion >> 8) & 3) as u8,
        })
    }
}

pub struct FisicaLcn {
    placa: PlacaLcn,
    pub rev: u8,
    pub radio_rev: u8,
    pub canal: u8,
    encendida: bool,
    /// La potencia se gobierna con el detector (TSSI); si no, por temperatura.
    por_detector: bool,
    potencia: potencia::Estado,
    segundos: u32,
    contador_de_calibracion: u32,
    temperatura_de_calibracion: u16,
}

impl FisicaLcn {
    pub fn nueva(d: &D11, placa: PlacaLcn) -> Result<FisicaLcn, Fallo> {
        let v = d.r16(crate::d11::VERSION_FISICA);
        let (tipo, rev) = ((v >> 8) & 0xF, (v & 0xFF) as u8);
        if tipo != TIPO {
            return Err(Fallo::protocolo(format!("se esperaba la capa LCN y la versión de la capa es {v:#06x}")));
        }
        if rev != 1 {
            return Err(Fallo::no_soportado(&format!("la capa física LCN de revisión {rev}: está escrita la 1")));
        }
        let id = d.id_de_radio();
        let (radio, radio_rev) = (((id >> 12) & 0xFFFF) as u16, (id >> 28) as u8);
        if radio != RADIO_2064 {
            return Err(Fallo::no_soportado(&format!("la radio {radio:#06x} con la capa física LCN (se conoce la 2064)")));
        }
        d.lectura_radio.set(LECTURA);
        let por_detector = placa.banderas & SIN_AMPLIFICADOR == 0 && placa.opcion_de_temperatura == 3;
        Ok(FisicaLcn {
            placa,
            rev,
            radio_rev,
            canal: 1,
            encendida: false,
            por_detector,
            potencia: potencia::Estado::nuevo(),
            segundos: 0,
            contador_de_calibracion: 0,
            temperatura_de_calibracion: 0,
        })
    }

    pub(super) fn con(&self, bandera: u32) -> bool {
        self.placa.banderas & bandera != 0
    }

    /// Pone en marcha la capa y la radio en `canal`, con la MAC detenida.
    pub fn iniciar(&mut self, d: &D11, canal: u8) -> Result<(), Fallo> {
        comprobar_canal(canal)?;
        d.detener()?;
        let r = self.iniciar_detenida(d, canal);
        d.soltar();
        r
    }

    fn iniciar_detenida(&mut self, d: &D11, canal: u8) -> Result<(), Fallo> {
        self.banderas_del_amplificador(d)?;
        // La parte analógica y la radio, encendidas.
        d.fis_y(0x43B, !0x0007);
        self.interruptor(d, true);
        self.encendida = true;
        self.canal = canal;
        self.contador_de_calibracion = 0;
        self.temperatura_de_calibracion = self.placa.temperatura_de_fabrica;
        self.potencia = potencia::Estado::nuevo();

        d.fis_o(0x44A, 0x0080);
        d.fis_y(0x44A, !0x0080);
        // Reloj de los convertidores al doble en envío y recepción.
        d.fis_o(0x6D1, 0x0080);
        d.pon_fis(0x6D0, 0x0007);
        self.sacudir_afe(d);
        d.pon_fis(0x60A, 160);
        d.pon_fis(0x46A, 25);

        self.cargar_tablas(d);
        self.banda_base(d);
        self.iniciar_radio(d)?;
        self.iniciar_potencia(d)?;
        self.cambiar(d, canal)?;

        d.cc_indirecto(0x658, 0, !0xF, 0x9)?;
        d.cc_indirecto(0x650, 0, 0, 0x03CD_DDDD)?;
        if self.con(EPA) && !self.por_detector {
            self.potencia_por_indice(d, potencia::INDICE_FIJO);
        }
        // El ajuste automático de ganancia parte de cero.
        d.fis_o(0x448, 0x4000);
        espera::pausa_us(100);
        d.fis_y(0x448, !0x4000);
        self.control_de_potencia(d, potencia::Control::Equipo);
        self.potencia_por_omision(d);
        self.calibrar(d)
    }

    /// Las placas con amplificador externo mueven sus patillas de otra forma.
    fn banderas_del_amplificador(&self, d: &D11) -> Result<(), Fallo> {
        if !self.con(EPA) {
            return Ok(());
        }
        if self.placa.revision >= 0x1250 && self.con(BLUETOOTH_EPA) {
            d.escribir_compartida(shm::ANFITRION_5, d.leer_compartida(shm::ANFITRION_5) | 0x0001);
        } else {
            d.escribir_compartida(shm::ANFITRION_4, d.leer_compartida(shm::ANFITRION_4) | 0x4000);
            d.cc_marcar(0x6C, 0x40)?;
        }
        Ok(())
    }

    fn sacudir_afe(&self, d: &D11) {
        let valor = d.fis(0x43C);
        let sobre = d.fis(0x43B);
        d.pon_fis(0x43C, valor | 1);
        d.pon_fis(0x43B, sobre | 1);
        d.pon_fis(0x43C, valor & !1);
        d.pon_fis(0x43B, sobre & !1);
        d.pon_fis(0x43C, valor);
        d.pon_fis(0x43B, sobre);
    }

    fn cargar_tablas(&self, d: &D11) {
        for (id, desde, datos) in &tablas::FIJAS {
            match datos {
                Datos::B(v) => d.poner_tabla8(PUERTA, *id, *desde, v),
                Datos::M(v) => d.poner_tabla16(PUERTA, *id, *desde, v),
                Datos::L(v) => d.poner_tabla32(PUERTA, *id, *desde, v),
            }
        }
        if self.con(BLUETOOTH_EPA) {
            d.poner_tabla16(PUERTA, T_SECUENCIA_RF, 4, &[100]);
        }
        if !self.con(EPA) {
            d.poner_tabla16(PUERTA, T_SECUENCIA_RF, 0, &[150, 220]);
        }
        self.cargar_ganancias_de_envio(d);
        let conmutador: &[u16; 64] = match (self.con(EPA), self.con(BLUETOOTH_EPA)) {
            (true, true) if self.placa.revision < 0x1250 => &tablas::CONMUTADOR_BT_EPA,
            (true, true) => &tablas::CONMUTADOR_BT_EPA_P250,
            (true, false) => &tablas::CONMUTADOR_EPA,
            (false, true) => &tablas::CONMUTADOR_BT,
            (false, false) => &tablas::CONMUTADOR,
        };
        d.poner_tabla16(PUERTA, T_CONMUTADOR, 0, conmutador);
        self.cargar_potencia_de_rf(d);
        // Sin predistorsión: la tabla de compensación, neutra.
        let mut neutra = [0u32; 128];
        for v in neutra.iter_mut().skip(1).step_by(2) {
            *v = 0x0008_0000;
        }
        d.poner_tabla32(PUERTA, T_PAPD, 0, &neutra);
    }

    fn banda_base(&mut self, d: &D11) {
        d.pon_rad(0x11C, 0);
        for reg in [0x43B, 0x43C, 0x44C, 0x4E6, 0x4F9, 0x4B0, 0x938, 0x4B0, 0x44E] {
            d.pon_fis(reg, 0);
        }
        d.fis_o(0x567, 0x0003);
        d.fis_o(0x44A, 0x0044);
        d.pon_fis(0x44A, 0x0080);
        if !self.con(EPA) {
            self.potencia_por_indice(d, 52);
        }
        d.fis_ms(0x634, 0xFF00, 0x0C);
        if self.con(EPA) {
            d.fis_ms(0x634, 0xFF00, 0x0A);
            d.pon_fis(0x910, 1);
        }
        d.fis_ms(0x448, !0x0300, 0x0100);
        d.fis_ms(0x608, 0xFF00, 0x17);
        d.fis_ms(0x604, !0x07FF, 0x3EA);

        d.fis_o(0x805, 0x0001);
        d.fis_ms(0x42F, !0x0007, 0x0003);
        d.fis_ms(0x030, !0x0007, 0x0003);
        d.pon_fis(0x414, 0x1E10);
        d.pon_fis(0x415, 0x0640);
        d.fis_ms(0x4DF, 0x00FF, 0xF700);
        d.fis_o(0x44A, 0x0044);
        d.pon_fis(0x44A, 0x0080);
        d.fis_ms(0x434, 0xFF00, 0xFD);
        d.fis_ms(0x420, 0xFF00, 16);
        if self.placa.revision >= 0x1204 {
            d.rad_ms(0x09B, !0xF0, 0xF0);
        }
        d.pon_fis(0x7D6, 0x0902);
        d.fis_ms(0x429, !0x000F, 0x0009);
        d.fis_ms(0x429, !0x03F0, 0x0E << 4);

        // Propio de la revisión 1.
        d.fis_ms(0x423, 0xFF00, 0x46);
        d.fis_ms(0x411, 0xFF00, 1);
        d.fis_ms(0x434, 0xFF00, 0xFF);
        d.fis_ms(0x656, !0x000F, 2);
        d.fis_o(0x44D, 0x0004);
        d.rad_o(0x0F7, 0x04);
        d.rad_y(0x0F1, !0x03);
        d.rad_ms(0x0F2, !0xF8, 0x90);
        d.rad_ms(0x0F3, !0x03, 0x02);
        d.rad_ms(0x0F3, !0xF0, 0xA0);
        d.rad_o(0x11F, 0x02);
        self.borrar_desplazamientos_de_potencia(d);
        d.fis_ms(0x4D0, !0x7FC0, 10 << 6);
    }

    fn iniciar_radio(&mut self, d: &D11) -> Result<(), Fallo> {
        for &(reg, v) in &tablas::RADIO_2064 {
            d.pon_rad(reg, v);
        }
        for (reg, v) in [
            (0x032, 0x62),
            (0x033, 0x19),
            (0x090, 0x10),
            (0x010, 0x00),
            (0x060, 0x7F),
            (0x061, 0x72),
            (0x062, 0x7F),
            (0x01D, 0x02),
            (0x01E, 0x06),
        ] {
            d.pon_rad(reg, v);
        }
        d.pon_fis(0x4EA, 0x4688);
        d.fis_ms(0x4EB, !0x0007, if self.con(EPA) { 2 } else { 3 });
        d.fis_y(0x4EB, !0x01C0);
        d.pon_fis(0x46A, 25);
        d.poner_tabla16(PUERTA, T_IQLOCAL, 85, &[0]);
        self.calibrar_resistencia(d)?;
        // Los filtros, con su valor de la revisión 1.
        let v: u16 = 11 << 10 | 11 << 5 | 11;
        for reg in 0x933..=0x936 {
            d.pon_fis(reg, v);
        }
        d.pon_fis(0x937, v & 0x1FF);
        if !self.con(EPA) {
            d.pon_rad(0x032, 0x6F);
            d.pon_rad(0x033, 0x19);
            d.pon_rad(0x039, 0x0E);
        }
        Ok(())
    }

    fn calibrar_resistencia(&self, d: &D11) -> Result<(), Fallo> {
        d.rad_y(0x05B, 0xFD);
        d.rad_o(0x004, 0x40);
        d.rad_o(0x120, 0x10);
        d.rad_o(0x078, 0x80);
        d.rad_o(0x129, 0x02);
        d.rad_o(0x057, 0x01);
        d.rad_o(0x05B, 0x02);
        espera::pausa_ms(5);
        let hecha = espera::hasta(100_000, || d.rad(0x05C) & 0x20 != 0);
        d.rad_y(0x05B, 0xFD);
        d.rad_y(0x057, 0xFE);
        if !hecha {
            return Err(Fallo::plazo("la calibración de resistencia de la radio 2064 no termina"));
        }
        Ok(())
    }

    /// Cambia de canal avisando al microcódigo.
    pub fn sintonizar(&mut self, d: &D11, canal: u8) -> Result<(), Fallo> {
        comprobar_canal(canal)?;
        d.detener()?;
        let r = self.cambiar(d, canal);
        d.soltar();
        r
    }

    fn cambiar(&mut self, d: &D11, canal: u8) -> Result<(), Fallo> {
        d.escribir_compartida(shm::CANAL, u16::from(canal));
        self.ajustes_del_canal(d, canal)?;
        d.fis_o(0x44A, 0x0044);
        d.pon_fis(0x44A, 0x0080);
        self.sintetizador(d, canal);
        espera::pausa_ms(1);
        self.sacudir_afe(d);
        let (centro, factor) = tablas::CENTRO.get(usize::from(canal - 1)).copied().unwrap_or(tablas::CENTRO[0]);
        d.pon_fis(0x657, centro);
        d.pon_fis(0x658, factor);
        d.fis_ms(0x448, !0x0300, if canal == 14 { 0x0200 } else { 0x0100 });
        filtro_cck(d, if canal == 14 { 3 } else { 2 });
        filtro_ofdm(d, if self.con(EPA) { 0 } else { 3 });
        d.fis_ms(0x4EB, !0x0038, 1 << 3);
        if self.por_detector {
            self.preparar_detector(d);
        }
        self.canal = canal;
        Ok(())
    }

    /// El PLL del chip cambia según el canal para alejar sus espurias, y con él
    /// el reloj de la MAC.
    fn ajustes_del_canal(&self, d: &D11, canal: u8) -> Result<(), Fallo> {
        let con_espurias = !matches!(canal, 1..=4 | 9..=12);
        let pll: [(u32, u32, u32); 3] = if con_espurias {
            [(2, 0, 0x0314_0C04), (3, 0xFF00_0000, 0x0033_3333), (4, 0, 0x202C_2820)]
        } else {
            [(2, 0, 0x0300_0C04), (3, 0xFF00_0000, 0), (4, 0, 0x2000_05C0)]
        };
        for (indice, deja, pone) in pll {
            d.cc_indirecto(0x660, indice, deja, pone)?;
        }
        d.cc_marcar(0x600, 0x0000_0400)?;
        d.pon_fis(0x942, 0);
        if con_espurias {
            d.pon_fis(0x942, 0x0007);
            d.pon_fis(0x93B, (1 << 13) + 23);
            d.pon_fis(0x93C, (1 << 13) + 1989);
            d.pon_fis(0x44A, 0x0084);
            d.pon_fis(0x44A, 0x0080);
            d.pon_fis(0x6D3, 0x2222);
            d.pon_fis(0x6D3, 0x2220);
        } else {
            d.pon_fis(0x93B, 23);
            d.pon_fis(0x93C, 1989);
        }
        d.frecuencia_de_la_mac(if con_espurias { 0x000C_7CE0 } else { 0x000C_CCCD });
        d.fis_ms(0x424, 0x00FF, if con_espurias { 0x1F00 } else { 0x1B00 });
        d.pon_fis(0x425, if con_espurias { 0x590A } else { 0x5907 });
        d.fis_o(0x44A, 0x0044);
        d.pon_fis(0x44A, 0x0080);
        Ok(())
    }

    /// Programa el PLL de la radio 2064 para el canal.
    fn sintetizador(&self, d: &D11, canal: u8) {
        let mhz: u32 = if canal == 14 { 2484 } else { 2407 + 5 * u32::from(canal) };
        d.rad_ms(0x09D, !0x04, 0x04);
        d.pon_rad(0x09E, 0x0F);
        // Sintonía de los amplificadores, igual en los catorce canales.
        d.pon_rad(0x02A, 0x0B);
        d.rad_ms(0x030, !0x03, 0x0A & 0x03);
        d.rad_ms(0x091, !0x03, 0x00);
        d.rad_ms(0x038, !0x0F, 0x07);
        d.rad_ms(0x030, !0x0C, (0x0A << 2) & 0x0C);
        d.rad_ms(0x05E, !0x0F, 0x88 & 0x0F);
        d.rad_ms(0x05E, !0xF0, (0x88 << 4) & 0xF0);
        d.pon_rad(0x06C, 0x80);
        let encendido = d.rad(0x044);
        let encendido_forzado = d.rad(0x12B);
        d.rad_o(0x044, 0x07);
        d.rad_o(0x12B, 0x07 << 1);

        let cristal = u64::from(CRISTAL);
        let fpfd = cristal << 1;
        let divisor_de_calibracion: u64 = 1;
        let fvco3 = u64::from(mhz) * 3;
        let fref3 = 2 * fpfd;
        let qfcal = cristal * divisor_de_calibracion / 1_000_000;
        d.pon_rad(0x04F, 0x02);
        let d15 = (cristal * divisor_de_calibracion * 4 / 5) / 1_000_000 - 1;
        d.pon_rad(0x052, (d15 >> 2) as u16 & 0x07);
        d.pon_rad(0x053, (d15 as u16 & 0x3) << 5);
        let d16 = qfcal * 8 / (d15 + 1) - 1;
        d.pon_rad(0x051, d16 as u16);
        let f16 = ((d16 + 1) * (d15 + 1)) / qfcal;
        let cuenta = f16 * 3 * u64::from(mhz) / 32 - 1;
        d.rad_ms(0x053, !0x0F, (cuenta >> 8) as u16 & 0x0F);
        d.rad_o(0x053, 0x10);
        d.pon_rad(0x054, cuenta as u16 & 0xFF);

        let producto = fvco3 * (1_000_000 >> 4);
        let mut entero = (producto / fref3) << 4;
        let mut resto = (producto % fref3) << 4;
        while resto >= fref3 {
            entero += 1;
            resto -= fref3;
        }
        let fraccion = redondear(resto, fref3, 20);
        d.rad_ms(0x045, !0x1F, (entero >> 4) as u16 & 0x1F);
        d.rad_ms(0x046, !0x1F0, (entero << 4) as u16 & 0x1F0);
        d.rad_ms(0x046, !0x0F, (fraccion >> 16) as u16 & 0x0F);
        d.pon_rad(0x047, (fraccion >> 8) as u16 & 0xFF);
        d.pon_rad(0x048, fraccion as u16 & 0xFF);
        d.pon_rad(0x040, 0xFB);
        d.pon_rad(0x041, 0x9A);
        d.pon_rad(0x042, 0xA3);
        d.pon_rad(0x043, 0x0C);

        // La corriente de la bomba de carga, según la ganancia del oscilador.
        let h29: i64 = 200 / 200;
        let d28 = (68 - 27) * (fvco3 as i64 / 2 - 3000) / (4200 - 3000) + 27;
        let h28 = (d28 * 10) / 30;
        let e30 = (10_500 - 680) / 490;
        let g30 = 680 + e30 * 490;
        let h30 = (g30 * 10) / 2640;
        let corriente = 1250 * h29 * 100 / h28.max(1) / h30.max(1);
        d.rad_ms(0x03C, !0x3F, corriente as u16 & 0x3F);
        d.pon_rad(0x03C, if canal <= 5 { 0x08 } else { 0x07 });
        d.pon_rad(0x03D, 0x03);
        d.rad_ms(0x044, !0x0C, 0x0C);
        espera::pausa_us(1);
        self.calibrar_oscilador(d);
        d.pon_rad(0x044, encendido);
        d.pon_rad(0x12B, encendido_forzado);
        // Propio de la revisión 1.
        d.pon_rad(0x038, 3);
        d.pon_rad(0x091, 7);
        if !self.con(EPA) {
            const PA: [u16; 14] = [0xD, 0xE, 0xD, 0xD, 0xD, 0xC, 0xA, 0xB, 0xB, 0x3, 0x3, 0x2, 0x0, 0x0];
            d.pon_rad(0x02A, 0x0F);
            d.pon_rad(0x091, 0x3);
            d.pon_rad(0x038, 0x3);
            d.pon_rad(0x038, PA.get(usize::from(canal - 1)).copied().unwrap_or(0));
        }
    }

    pub(super) fn calibrar_oscilador(&self, d: &D11) {
        d.rad_o(0x057, 0x08);
        let base = d.rad(0x056) & 0xF8;
        d.pon_rad(0x056, base);
        espera::pausa_us(1);
        d.pon_rad(0x056, base | 0x03);
        espera::pausa_us(1);
        d.pon_rad(0x056, base | 0x07);
        espera::pausa_us(300);
        d.rad_y(0x057, !0x08);
    }

    // --- El interruptor de la radio ---

    fn interruptor(&self, d: &D11, encender: bool) {
        if encender {
            d.fis_y(0x44C, !0x1F00);
            d.fis_y(0x4B0, !0x0808);
            d.fis_y(0x4F9, !0x0008);
        } else {
            d.fis_y(0x44D, !0x7C00);
            d.fis_o(0x44C, 0x1F00);
            d.fis_y(0x4B7, !0x7F00);
            d.fis_y(0x4B1, !0x2000);
            d.fis_o(0x4B0, 0x0808);
            d.fis_y(0x4FA, !0x0008);
            d.fis_o(0x4F9, 0x0008);
        }
    }

    pub fn radio(&mut self, d: &D11, encender: bool) -> Result<(), Fallo> {
        if encender == self.encendida {
            return Ok(());
        }
        d.detener()?;
        self.interruptor(d, encender);
        self.encendida = encender;
        d.soltar();
        if encender {
            self.sintonizar(d, self.canal)?;
        }
        Ok(())
    }

    /// `None`: diversidad entre las dos antenas.
    pub fn antena_de_recepcion(&mut self, d: &D11, antena: Option<u8>) {
        let valor = u16::from(antena.map_or(3, |a| a & 1));
        d.bandera(crate::d11::anfitrion::AYUDA_ANTENAS, antena.is_none());
        match antena {
            None => d.fis_ms(0x410, !0x0003, 0x0002 | u16::from(valor == 2)),
            Some(_) => d.fis_ms(0x410, !0x0003, valor),
        }
    }

    /// La potencia recibida en dBm. `estado` son las palabras que el
    /// microcódigo anota de la capa física.
    pub fn senal(&self, estado: &[u16; 6]) -> i8 {
        let mut v = i32::from(estado[1] as u8 as i8);
        let indice = usize::from(estado[2] >> 10);
        v += i32::from(tablas::RSSI_POR_GANANCIA.get(indice).copied().unwrap_or(0));
        if v > -46 && indice > 18 {
            v += 7;
        }
        (v + 2).clamp(-127, 0) as i8
    }

    // --- Cada segundo ---

    pub fn segundo(&mut self, d: &D11) -> Result<(), Fallo> {
        self.segundos = self.segundos.wrapping_add(1);
        if !self.encendida || !self.segundos.is_multiple_of(120) || self.por_detector {
            return Ok(());
        }
        d.detener()?;
        let r = self.al_dia_por_temperatura(d);
        d.soltar();
        r
    }

    fn al_dia_por_temperatura(&mut self, d: &D11) -> Result<(), Fallo> {
        self.ajustar_por_temperatura(d);
        let ahora = self.temperatura(d);
        let diferencia = potencia::con_signo9(ahora) - potencia::con_signo9(self.temperatura_de_calibracion);
        if self.contador_de_calibracion <= 90 && diferencia.abs() <= 60 {
            self.contador_de_calibracion += 1;
            return Ok(());
        }
        self.calibrar_envio(d)?;
        self.calibrar_oscilador(d);
        self.temperatura_de_calibracion = ahora;
        self.contador_de_calibracion = 0;
        Ok(())
    }

    /// Deja de oír el aire mientras se calibra, o vuelve a oírlo.
    pub(super) fn sordera(&self, d: &D11, sorda: bool) {
        d.fis_ms(0x4B0, !0x0020, if sorda { 0x0020 } else { 0 });
        d.fis_y(0x4B1, !0x0200);
        d.fis_ms(0x410, !0x0060, if sorda { 0 } else { 0x0060 });
        d.fis_ms(0x410, !0x0080, if sorda { 0x0080 } else { 0 });
    }
}

fn comprobar_canal(canal: u8) -> Result<(), Fallo> {
    if !(1..=14).contains(&canal) {
        return Err(Fallo::no_soportado(&format!("el canal {canal}: la capa LCN va del 1 al 14")));
    }
    Ok(())
}

/// `dividendo * 2^bits / divisor`, redondeado.
fn redondear(dividendo: u64, divisor: u64, bits: u32) -> u64 {
    ((dividendo << bits) + divisor / 2) / divisor.max(1)
}

fn filtro_cck(d: &D11, tipo: u16) {
    const REGISTROS: [u16; 16] =
        [0x910, 0x91E, 0x91F, 0x924, 0x925, 0x926, 0x920, 0x921, 0x927, 0x928, 0x929, 0x922, 0x923, 0x930, 0x931, 0x932];
    if let Some(f) = tablas::FILTROS_CCK.iter().find(|f| f[0] == tipo) {
        for (&reg, &v) in REGISTROS.iter().zip(&f[1..]) {
            d.pon_fis(reg, v);
        }
    }
}

fn filtro_ofdm(d: &D11, tipo: u16) {
    const REGISTROS: [u16; 16] =
        [0x90F, 0x900, 0x901, 0x906, 0x907, 0x908, 0x902, 0x903, 0x909, 0x90A, 0x90B, 0x904, 0x905, 0x90C, 0x90D, 0x90E];
    if let Some(f) = tablas::FILTROS_OFDM.iter().find(|f| f[0] == tipo) {
        for (&reg, &v) in REGISTROS.iter().zip(&f[1..]) {
            d.pon_fis(reg, v);
        }
    }
}
