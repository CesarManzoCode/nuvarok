//! La capa física N en 2,4 GHz y canales de 20 MHz: las revisiones 3 a 6 con la
//! radio 2056 (BCM43224, BCM43225 y las BCM4322 y BCM43222 cuya capa es de esas
//! revisiones) y, en `rev12.rs`, las 1 y 2 con la radio 2055 (BCM4321). Los
//! registros y las secuencias son los que usa brcmsmac (licencia ISC); las
//! tablas están en `tablas.rs`.
//!
//! La potencia de envío es fija (índice 40 de la tabla de ganancias; 91 en las
//! revisiones 1 y 2) y no se hacen las calibraciones de I/Q, de portadora ni del
//! medidor de señal.

mod ajustes;
mod radio;
mod rev12;
mod tablas;

use alloc::format;

use controlador::{Fallo, espera};

use crate::d11::{D11, shm};
use crate::fisica::Datos;
use crate::sprom::Sprom;

const TIPO: u16 = 4;
const RADIO_2055: u16 = 0x2055;
const RADIO_2056: u16 = 0x2056;
/// El bit con que se lee un registro de la radio 2056.
const LECTURA: u16 = 0x100;
/// La puerta de las tablas de esta capa: dirección, palabra alta y baja.
const PUERTA: (u16, u16, u16) = (0x72, 0x74, 0x73);

/// Identificadores de tabla.
const T_SECUENCIA_RF: u16 = 7;
const T_ANALOGICA: u16 = 8;
const T_CONMUTADOR: u16 = 9;
const T_IQLOCAL: u16 = 15;
const T_RUIDO: u16 = 16;
const T_POTENCIA: [u16; 2] = [26, 27];
const T_PESOS: u16 = 30;

/// Banderas de la placa.
const LNA_EXTERNO: u32 = 0x0000_1000;
/// Segundas banderas de la placa.
const HEREDADA: u32 = 0x0000_0080;
const SIN_SESGO_DE_FRONTAL: u32 = 0x0000_0100;
const GPLL: u32 = 0x0000_0400;
const CCK_POR_UNA_ANTENA: u32 = 0x0000_1000;
const GPLL_2: u32 = 0x0001_0000;
const SALIDA_DE_CRISTAL: u32 = 0x0008_0000;

/// El reloj de la capa física forzado, en el registro de control del núcleo.
const FORZAR_RELOJ: u32 = 0x0002_0000;

/// El índice de la tabla de ganancias con que se envía.
const INDICE_DE_POTENCIA: u16 = 40;

/// Lo que la SPROM dice de la placa y esta capa necesita.
#[derive(Clone)]
pub struct PlacaN {
    banderas: u32,
    banderas2: u32,
    /// Ganancia del amplificador externo de 2,4 GHz; 2 si es el del chip.
    amplificador: u8,
    rango_del_detector: u8,
    aislamiento: u8,
    conmutador: u8,
    cadenas_de_envio: u8,
    cadenas_de_recepcion: u8,
    /// El modelo de la placa.
    modelo: u16,
}

impl PlacaN {
    pub fn de(s: &Sprom, modelo: u16) -> Result<PlacaN, Fallo> {
        if !matches!(s.revision, 4 | 5 | 8..=11) {
            return Err(Fallo::no_soportado(&format!("la capa N con una SPROM de revisión {}", s.revision)));
        }
        let banderas = u32::from(s.banderas) | u32::from(s.banderas_altas) << 16;
        let desde_la_8 = s.revision >= 8;
        let banderas2 = u32::from(s.banderas2) | if desde_la_8 { u32::from(s.palabra(0x8A)) << 16 } else { 0 };
        let frontal = if desde_la_8 { s.palabra(0xAE) } else { 0 };
        let cadenas = if desde_la_8 { s.palabra(0xA2) } else { 0 };
        // Sin decirlo, las dos.
        let cadenas_de = |v: u16| match (v & 0xF) as u8 & 3 {
            0 => 3,
            c => c,
        };
        Ok(PlacaN {
            banderas,
            banderas2,
            amplificador: ((frontal & 0x0006) >> 1) as u8,
            rango_del_detector: ((frontal & 0x00F8) >> 3) as u8,
            aislamiento: ((frontal & 0x0700) >> 8) as u8,
            conmutador: ((frontal & 0xF800) >> 11) as u8,
            cadenas_de_envio: cadenas_de(cadenas),
            cadenas_de_recepcion: cadenas_de(cadenas >> 4),
            modelo,
        })
    }
}

pub struct FisicaN {
    placa: PlacaN,
    pub rev: u8,
    pub radio_rev: u8,
    pub canal: u8,
    encendida: bool,
    /// Cuántas veces se pidió dejar de buscar portadora.
    sorda: u32,
    clasificador: u16,
    recorte: [u16; 2],
}

impl FisicaN {
    pub fn nueva(d: &D11, placa: PlacaN) -> Result<FisicaN, Fallo> {
        let v = d.r16(crate::d11::VERSION_FISICA);
        let (tipo, rev) = ((v >> 8) & 0xF, (v & 0xFF) as u8);
        if tipo != TIPO {
            return Err(Fallo::protocolo(format!("se esperaba la capa N y la versión de la capa es {v:#06x}")));
        }
        if !(1..=6).contains(&rev) {
            return Err(Fallo::no_soportado(&format!(
                "la capa física N de revisión {rev}: están escritas las 1 a 6"
            )));
        }
        let id = d.id_de_radio();
        let (radio, radio_rev) = (((id >> 12) & 0xFFFF) as u16, (id >> 28) as u8);
        let esperada = if rev < 3 { RADIO_2055 } else { RADIO_2056 };
        if radio != esperada {
            return Err(Fallo::no_soportado(&format!(
                "la radio {radio:#06x} con la capa física N de revisión {rev} (se conoce la {esperada:04x})"
            )));
        }
        if rev >= 5 && !matches!(radio_rev, 5..=9 | 11) {
            return Err(Fallo::no_soportado(&format!("la radio 2056 de revisión {radio_rev}")));
        }
        d.lectura_radio.set(LECTURA);
        Ok(FisicaN { placa, rev, radio_rev, canal: 1, encendida: false, sorda: 0, clasificador: 0, recorte: [0; 2] })
    }

    /// Las cadenas con que se envía, un bit cada una.
    pub fn cadenas(&self) -> u8 {
        self.placa.cadenas_de_envio
    }

    /// Si la placa usa el amplificador del chip.
    fn amplificador_interno(&self) -> bool {
        self.placa.amplificador == 2
    }

    /// La variante de la radio 2056 que dice qué tablas le tocan.
    fn variante(&self) -> usize {
        match (self.rev, self.radio_rev) {
            (3, _) => 0,
            (4, _) => 1,
            (_, 5) => 2,
            (_, 6) => 3,
            (_, 8) => 5,
            (_, 11) => 6,
            _ => 4,
        }
    }

    pub fn iniciar(&mut self, d: &D11, canal: u8) -> Result<(), Fallo> {
        self.canal = canal.clamp(1, 14);
        self.sorda = 0;
        if self.rev < 3 {
            return self.iniciar_rev12(d);
        }
        // Primero la radio; la capa se sintoniza entera al final, con sus
        // tablas ya cargadas.
        self.encender_radio(d)?;
        self.sintonizar_radio(d, self.canal)?;
        self.encendida = true;
        self.tablas(d);
        for reg in [0xE7, 0xEC, 0xE5, 0xE6, 0x91, 0x92] {
            d.pon_fis(reg, 0);
        }
        if self.rev < 6 {
            d.pon_fis(0x93, 0);
            d.pon_fis(0x94, 0);
        }
        d.fis_y(0xA1, !3);
        d.pon_fis(0x8F, 0);
        d.pon_fis(0xA5, 0);
        d.pon_fis(0x203, 32);
        d.pon_fis(0x201, 32);
        d.pon_fis(0x20D, if self.placa.banderas2 & SIN_SESGO_DE_FRONTAL != 0 { 160 } else { 184 });
        d.pon_fis(0x13A, 200);
        d.pon_fis(0x70, 80);
        d.pon_fis(0x1FF, 48);
        // Preámbulo mixto.
        d.fis_ms(0xED, !0x0004, 0x0100);
        self.cadenas_activas(d);
        if self.amplificador_interno() {
            for (uno, dos) in [(0x297, 0x298), (0x29B, 0x29C)] {
                d.fis_o(uno, 0x0001);
                d.fis_ms(dos, !(0x1FF << 7), (0xF588u32 << 7) as u16 & (0x1FF << 7));
            }
            self.filtros_del_amplificador_interno(d);
        } else if self.rev >= 5 {
            poner_filtro(d, 0x2C5, &tablas::FILTROS, 2);
        }
        self.ajustes(d)?;
        self.reiniciar_deteccion(d)?;
        d.marcas_del_nucleo(!0, crate::d11::TMS_RELOJ_MAC_FISICA)?;
        let anulacion = self.anular_amplificador(d);
        self.forzar_secuencia(d, 0x0001)?;
        self.forzar_secuencia(d, 0x0020)?;
        d.pon_fis(0x91, anulacion.0);
        d.pon_fis(0x92, anulacion.1);
        iniciar_cck(d);
        self.ganancias_de_envio(d);
        self.potencia_por_tabla(d);
        self.potencia_fija(d)?;
        // Solo las cadenas de recepción que la placa tiene.
        if self.placa.cadenas_de_recepcion != 3 {
            d.fis_ms(0xA2, !0x00F0, u16::from(self.placa.cadenas_de_recepcion) << 4);
        }
        // Los plazos de la MAC tras cada trama.
        d.pon_fis(0x77, 0x15);
        d.pon_fis(0xB4, 0x320);
        d.pon_fis(0x70, 50);
        self.ancho_del_filtro(d);
        self.sintonizar(d, self.canal)
    }

    /// Las tablas fijas y la del conmutador de antena de la placa.
    fn tablas(&self, d: &D11) {
        for (id, desde, datos) in &tablas::ESTATICAS {
            self.tabla(d, *id, *desde, datos);
        }
        if let Some(datos) = tablas::CONMUTADOR.get(usize::from(self.placa.conmutador)) {
            self.tabla(d, T_CONMUTADOR, 0, datos);
        }
    }

    fn tabla(&self, d: &D11, id: u16, desde: u16, datos: &Datos) {
        // La 43224 de revisión 1 pierde el sitio en la tabla del conmutador:
        // se apunta entrada por entrada.
        if id == T_CONMUTADOR && d.chip.id == 0xA8D8 && d.chip.rev == 1 {
            if let Datos::M(valores) = datos {
                d.apuntar_tabla(PUERTA, id, desde);
                for (sitio, &v) in (desde..).zip(valores.iter()) {
                    d.fis(PUERTA.2);
                    d.apuntar_tabla(PUERTA, id, sitio);
                    d.pon_fis(PUERTA.2, v);
                }
                return;
            }
        }
        match datos {
            Datos::B(v) => d.poner_tabla8(PUERTA, id, desde, v),
            Datos::M(v) => d.poner_tabla16(PUERTA, id, desde, v),
            Datos::L(v) => d.poner_tabla32(PUERTA, id, desde, v),
        }
    }

    fn cadenas_activas(&self, d: &D11) {
        let envio = self.placa.cadenas_de_envio;
        let activas = match envio {
            1 => 0x11,
            2 => 0x22,
            _ => 0x33,
        };
        d.fis_ms(0xA2, !0x00FF, activas);
        if envio == 3 {
            d.fis_y(0xA1, !0x0001);
        } else {
            d.fis_o(0xA1, 0x0001);
        }
    }

    fn filtros_del_amplificador_interno(&self, d: &D11) {
        poner_filtro(d, 0x186, &tablas::FILTROS, 0);
        poner_filtro(d, 0x195, &tablas::FILTROS, 1);
        poner_filtro(d, 0x2C5, &tablas::FILTROS, if self.canal == 14 { 6 } else { 2 });
    }

    /// El clasificador de tramas: cambia los bits de `mascara` y devuelve los
    /// tres que quedan.
    fn clasificar(&self, d: &D11, mascara: u16, valor: u16) -> u16 {
        let v = (d.fis(0xB0) & 0x7 & !mascara) | (valor & mascara);
        d.fis_ms(0xB0, !0x7, v);
        v
    }

    /// Dejar de buscar portadora mientras se toca la capa (o volver a buscarla).
    fn sorda(&mut self, d: &D11, si: bool) -> Result<(), Fallo> {
        if si {
            if self.sorda == 0 {
                self.clasificador = self.clasificar(d, 0, 0);
                self.clasificar(d, 0x7, 4);
                self.recorte = [d.fis(0x2C), d.fis(0x42)];
                d.pon_fis(0x2C, 0xFFFF);
                d.pon_fis(0x42, 0xFFFF);
            }
            self.sorda = self.sorda.saturating_add(1);
            self.reiniciar_deteccion(d)?;
            self.forzar_secuencia(d, 0x0020)
        } else {
            self.sorda = self.sorda.saturating_sub(1);
            if self.sorda == 0 {
                self.clasificar(d, 0x7, self.clasificador);
                d.pon_fis(0x2C, self.recorte[0]);
                d.pon_fis(0x42, self.recorte[1]);
            }
            Ok(())
        }
    }

    /// Reinicia la detección de canal ocupado.
    fn reiniciar_deteccion(&self, d: &D11) -> Result<(), Fallo> {
        d.marcas_del_nucleo(!0, FORZAR_RELOJ)?;
        let v = d.fis(0x01);
        d.pon_fis(0x01, v | 0x4000);
        espera::pausa_us(1);
        d.pon_fis(0x01, v & !0x4000);
        d.marcas_del_nucleo(!FORZAR_RELOJ, 0)
    }

    /// Ordena a la radio una secuencia (envío a recepción o al revés, o volver
    /// a recibir desde cero) y espera a que acabe. `disparo` es su bit.
    fn forzar_secuencia(&self, d: &D11, disparo: u16) -> Result<(), Fallo> {
        let antes = d.fis(0xA1);
        d.fis_o(0xA1, 0x0003);
        d.fis_o(0xA3, disparo);
        let hecha = espera::hasta(200, || d.fis(0xA4) & disparo == 0);
        d.pon_fis(0xA1, antes);
        if !hecha {
            return Err(Fallo::protocolo(format!("la capa N no acabó la secuencia de radio {disparo:#06x}")));
        }
        Ok(())
    }

    /// Fuerza el amplificador apagado y devuelve lo que había.
    fn anular_amplificador(&self, d: &D11) -> (u16, u16) {
        let antes = (d.fis(0x91), d.fis(0x92));
        d.pon_fis(0x91, 0x480);
        d.pon_fis(0x92, 0x480);
        antes
    }

    /// Las tablas de ganancia de envío que tocan con este amplificador.
    fn tabla_de_ganancias(&self) -> &'static [u32; 128] {
        if self.amplificador_interno() {
            match self.rev {
                6 => &tablas::GANANCIAS_IPA_REV6,
                5 => &tablas::GANANCIAS_IPA_REV5,
                _ => &tablas::GANANCIAS_IPA,
            }
        } else if self.rev >= 5 && self.placa.amplificador == 3 {
            &tablas::GANANCIAS_EPA_ALTA
        } else {
            &tablas::GANANCIAS_EPA
        }
    }

    fn ganancias_de_envio(&self, d: &D11) {
        let ganancias = self.tabla_de_ganancias();
        for id in T_POTENCIA {
            d.poner_tabla32(PUERTA, id, 192, ganancias);
        }
        if !self.amplificador_interno() {
            return;
        }
        // La corrección de potencia de cada paso, según su ganancia del PGA.
        for (sitio, &g) in (576u16..).zip(ganancias.iter()) {
            let pga = ((g >> 24) & 0xF) as usize;
            let delta = i32::from(tablas::DELTA_IPA_2G.get(pga).copied().unwrap_or(0));
            for id in T_POTENCIA {
                d.poner_tabla32(PUERTA, id, sitio, &[delta as u32]);
            }
        }
    }

    /// Deja la potencia en manos de la tabla y no del detector.
    fn potencia_por_tabla(&self, d: &D11) {
        for id in T_POTENCIA {
            d.poner_tabla16(PUERTA, id, 64, &[0; 84]);
        }
        d.fis_y(0x1E7, !0xE000);
        d.fis_o(0x8F, 0x0100);
        d.fis_o(0xA5, 0x0100);
    }

    /// Las ganancias de cada cadena en el índice de potencia fijo.
    fn potencia_fija(&mut self, d: &D11) -> Result<(), Fallo> {
        let con_sordera = self.rev < 6;
        if con_sordera {
            self.sorda(d, true)?;
        }
        let ganancia = self.tabla_de_ganancias()[usize::from(INDICE_DE_POTENCIA)];
        let radio = (ganancia >> 16) as u16;
        let dac = ((ganancia >> 8) & 0x3F) as u16;
        let banda_base = (ganancia & 0xFF) as u16;
        for core in 0..2usize {
            d.fis_o(if core == 0 { 0x8F } else { 0xA5 }, 0x0100);
            d.pon_fis(if core == 0 { 0xAA } else { 0xAB }, dac);
            d.poner_tabla16(PUERTA, T_SECUENCIA_RF, 0x110 + core as u16, &[radio]);
            let mut palabra = [0u16];
            d.leer_tabla16(PUERTA, T_IQLOCAL, 87, &mut palabra);
            let nueva = if core == 0 {
                (palabra[0] & 0x00FF) | banda_base << 8
            } else {
                (palabra[0] & 0xFF00) | banda_base
            };
            d.poner_tabla16(PUERTA, T_IQLOCAL, 87, &[nueva]);
            if self.amplificador_interno() {
                let mut correccion = [0u32];
                d.leer_tabla32(PUERTA, T_POTENCIA[core], 576 + INDICE_DE_POTENCIA, &mut correccion);
                let reg = if core == 0 { 0x297 } else { 0x29B };
                d.fis_ms(reg, !(0x1FF << 4), ((correccion[0] as u16) << 4) & (0x1FF << 4));
                d.fis_o(reg, 0x0004);
            }
        }
        d.fis_y(0xBF, !0x001F);
        if con_sordera {
            self.sorda(d, false)?;
        }
        Ok(())
    }

    /// El ancho del filtro de envío para 20 MHz.
    fn ancho_del_filtro(&self, d: &D11) {
        let ancho: u16 = if self.amplificador_interno() { 4 } else { 1 };
        d.pon_fis(0xE8, ancho | ancho << 3 | ancho << 6 | ancho << 9);
        if self.amplificador_interno() {
            d.pon_fis(0xE9, 1 | 1 << 3 | 1 << 6 | 1 << 9);
        }
    }

    /// Cambia al canal `canal` de 2,4 GHz.
    pub fn sintonizar(&mut self, d: &D11, canal: u8) -> Result<(), Fallo> {
        if !(1..=14).contains(&canal) {
            return Err(Fallo::no_soportado(&format!("el canal {canal} con la capa N: solo la banda de 2,4 GHz")));
        }
        self.canal = canal;
        if self.rev < 3 {
            return self.sintonizar_rev12(d, canal);
        }
        let banda = self.sintonizar_radio(d, canal)?;
        // Si la capa quedó en 5 GHz, se pasa a 2,4 con su parte CCK parada.
        if d.fis(0x09) & 0x0001 != 0 {
            d.fis_y(0x09, !0x0001);
            let cabecera = d.r16(crate::d11::PARAMETRO_DE_CABECERA);
            d.w16(crate::d11::PARAMETRO_DE_CABECERA, cabecera | 0x0004);
            d.fis_y(0xC00 + 0x01, !0xC000);
            d.w16(crate::d11::PARAMETRO_DE_CABECERA, cabecera);
        }
        for (reg, v) in (0x1CE..).zip(banda) {
            d.pon_fis(reg, v);
        }
        if canal == 14 {
            self.clasificar(d, 0x2, 0);
            d.fis_o(0xC00 + 0x0A, 0x0800);
        } else {
            self.clasificar(d, 0x2, 0x2);
            d.fis_y(0xC00 + 0x0A, !0x0840);
        }
        self.potencia_fija(d)?;
        self.ancho_del_filtro(d);
        if self.amplificador_interno() {
            poner_filtro(d, 0x2C5, &tablas::FILTROS, if canal == 14 { 6 } else { 2 });
        }
        d.escribir_compartida(shm::CANAL, u16::from(canal));
        Ok(())
    }

    pub fn radio(&mut self, d: &D11, encender: bool) -> Result<(), Fallo> {
        if encender {
            if !self.encendida {
                if self.rev < 3 {
                    self.encender_2055(d)?;
                } else {
                    self.encender_radio(d)?;
                }
                self.encendida = true;
            }
            self.sintonizar(d, self.canal)
        } else {
            if self.rev < 3 {
                self.apagar_2055(d);
            } else {
                self.apagar_radio(d);
            }
            self.encendida = false;
            Ok(())
        }
    }

    /// La potencia recibida: la mayor de las cadenas, de las palabras de estado
    /// que deja la capa.
    pub fn senal(&self, estado: &[u16; 6]) -> i8 {
        let mut uno = estado[1] as u8 as i8;
        let mut dos = (estado[1] >> 8) as u8 as i8;
        // 16 y 32 dicen que la primera cadena no midió.
        if uno == 16 || uno == 32 {
            uno = dos;
            dos = estado[2] as u8 as i8;
        }
        uno.max(dos)
    }
}

fn poner_filtro(d: &D11, desde: u16, filtros: &[[u16; 15]], cual: usize) {
    if let Some(filtro) = filtros.get(cual) {
        for (reg, &v) in (desde..).zip(filtro.iter()) {
            d.pon_fis(reg, v);
        }
    }
}

/// La parte CCK (802.11b) de la capa N.
fn iniciar_cck(d: &D11) {
    let mut v = 0x1E1Fu16;
    for reg in 0xC88..=0xCA7u16 {
        d.pon_fis(reg, v);
        if reg == 0xC97 {
            v = 0x3E3F;
        } else {
            v = v.wrapping_sub(0x0202);
        }
    }
    d.pon_fis(0xC38, 0x668);
}
