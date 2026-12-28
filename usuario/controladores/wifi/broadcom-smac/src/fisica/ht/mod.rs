//! La capa física HT de la BCM4331 (14e4:4331): 802.11n de tres cadenas con la
//! radio 2059, en 2,4 GHz. brcmsmac no la trae; las tablas, las direcciones y
//! el orden de los pasos salen de lo que se sabe del aparato por b43.
//!
//! La potencia la gobierna el chip con su detector y los coeficientes que la
//! SPROM da para cada cadena. No hay calibraciones por programa.

mod radio;
pub mod tablas;

use alloc::format;

use controlador::{Fallo, espera};

use crate::d11::{CANAL, D11, PARAMETRO_DE_CABECERA, TMS_RELOJ_MAC_FISICA, VERSION_FISICA, shm};
use crate::sprom::Sprom;

/// La puerta de las tablas de esta capa: dirección, palabra alta y baja.
const PUERTA: (u16, u16, u16) = (0x72, 0x74, 0x73);
const TIPO: u16 = 7;
const RADIO_2059: u16 = 0x2059;
/// El bit que pide lectura a la radio 2059.
const LECTURA: u16 = 0x0200;
/// El bit del control del núcleo que fuerza el reloj.
const FORZAR_RELOJ: u32 = 0x0002_0000;
const FORZAR_RELOJ_MAC_FISICA: u16 = 0x0004;

// Registros de la capa.
const BBCFG: u16 = 0x001;
const BBCFG_RSTCCA: u16 = 0x4000;
const BBCFG_RSTRX: u16 = 0x8000;
const BANDA: u16 = 0x009;
const CLASIFICADOR: u16 = 0x0B0;
const CLASE_CCK: u16 = 0x0001;
const CLASE_OFDM: u16 = 0x0002;
const CLASES: u16 = 0x0007;
const IQLOCAL_ORDEN: u16 = 0x0C2;
const MUESTRAS_ORDEN: u16 = 0x0C3;
const MUESTRAS_VUELTAS: u16 = 0x0C4;
const MUESTRAS_ESPERA: u16 = 0x0C5;
const MUESTRAS_CUANTAS: u16 = 0x0C6;
const MUESTRAS_ESTADO: u16 = 0x0C7;
const MODO_TSSI: u16 = 0x122;
const CONTROL_N: u16 = 0x1E8;
const TSSI_REPOSO: u16 = 0x1E9;
const TSSI_REPOSO_2: u16 = 0x965;
const OBJETIVO: u16 = 0x1EA;
const OBJETIVO_2: u16 = 0x966;
/// La orden del control de potencia de cada cadena.
const ORDEN_DE_POTENCIA: [u16; 3] = [0x1E7, 0x222, 0x964];
const CON_CONTROL: u16 = 0xE000;
const INDICE_DE_PARTIDA: u16 = 0x007F;
const DETECTOR: [u16; 3] = [0x219, 0x21A, 0x21B];
const MODO_SECUENCIA: u16 = 0x800;
const DISPARO_SECUENCIA: u16 = 0x803;
const ESTADO_SECUENCIA: u16 = 0x804;
const RX_A_TX: u16 = 0x0001;
const VOLVER_A_RECIBIR: u16 = 0x0020;
const ORDEN_DE_RADIO: u16 = 0x810;
/// El amplificador de cada cadena, por interrupciones de la radio.
const AMPLIFICADORES: [u16; 3] = [0x84C, 0x86C, 0x88C];
/// El frente analógico de cada cadena: (imposición, valor).
const FRENTE: [(u16, u16); 3] = [(0x910, 0x911), (0x914, 0x915), (0x918, 0x919)];
/// El principio de los registros de radiofrecuencia de cada cadena.
const CADENA: [u16; 3] = [0x840, 0x860, 0x880];

/// Tres cadenas transmitiendo a la vez suman 4,75 dB sobre lo de cada una.
const SUMA_DE_CADENAS: i32 = 19;

/// Lo que la SPROM dice del amplificador de una cadena.
#[derive(Clone, Copy)]
struct Cadena {
    /// En cuartos de dBm.
    maxima: u8,
    a1: i16,
    b0: i16,
    b1: i16,
}

#[derive(Clone)]
pub struct PlacaHt {
    cadenas: [Cadena; 3],
    mascara: u8,
}

impl PlacaHt {
    pub fn de(s: &Sprom) -> Result<PlacaHt, Fallo> {
        if !(8..=11).contains(&s.revision) {
            return Err(Fallo::no_soportado(&format!("la capa HT con una SPROM de revisión {}", s.revision)));
        }
        let cadenas = [0x0C0usize, 0x0E0, 0x100].map(|d| Cadena {
            maxima: s.palabra(d) as u8,
            a1: s.palabra(d + 2) as i16,
            b0: s.palabra(d + 4) as i16,
            b1: s.palabra(d + 6) as i16,
        });
        let mascara = (s.palabra(0xA2) & 0x0007) as u8;
        Ok(PlacaHt { cadenas, mascara: if mascara == 0 { 7 } else { mascara } })
    }
}

pub struct FisicaHt {
    placa: PlacaHt,
    pub rev: u8,
    pub radio_rev: u8,
    pub canal: u8,
    encendida: bool,
    /// El límite pedido de potencia total, en cuartos de dBm.
    limite: Option<i32>,
}

impl FisicaHt {
    pub fn nueva(d: &D11, placa: PlacaHt) -> Result<FisicaHt, Fallo> {
        let v = d.r16(VERSION_FISICA);
        let (tipo, rev) = ((v >> 8) & 0xF, (v & 0xFF) as u8);
        if tipo != TIPO {
            return Err(Fallo::protocolo(format!("se esperaba la capa HT y la versión de la capa es {v:#06x}")));
        }
        if rev != 1 {
            return Err(Fallo::no_soportado(&format!("la capa física HT de revisión {rev}: está escrita la 1")));
        }
        let id = d.id_de_radio();
        let (radio, radio_rev) = (((id >> 12) & 0xFFFF) as u16, (id >> 28) as u8);
        if radio != RADIO_2059 {
            return Err(Fallo::no_soportado(&format!("la radio {radio:#06x} con la capa física HT (se conoce la 2059)")));
        }
        d.lectura_radio.set(LECTURA);
        Ok(FisicaHt { placa, rev, radio_rev, canal: 1, encendida: false, limite: None })
    }

    /// Las cadenas con que se envía, un bit cada una.
    pub fn cadenas(&self) -> u8 {
        self.placa.mascara
    }

    pub fn iniciar(&mut self, d: &D11, canal: u8) -> Result<(), Fallo> {
        comprobar_canal(canal)?;
        d.detener()?;
        let r = self.iniciar_detenida(d, canal);
        d.soltar();
        r
    }

    fn iniciar_detenida(&mut self, d: &D11, canal: u8) -> Result<(), Fallo> {
        encender_analogica(d);
        radio::iniciar(d)?;
        self.encendida = true;
        self.cambiar(d, canal)?;
        self.banda_base(d)?;
        self.control_de_potencia(d)?;
        // La banda base deja la radio como la encuentra: se vuelve a sintonizar.
        self.cambiar(d, canal)
    }

    fn banda_base(&self, d: &D11) -> Result<(), Fallo> {
        for (id, desde, datos) in &tablas::ESTATICAS {
            match datos {
                super::Datos::B(t) => d.poner_tabla8(PUERTA, *id, *desde, t),
                super::Datos::M(t) => d.poner_tabla16(PUERTA, *id, *desde, t),
                super::Datos::L(t) => d.poner_tabla32(PUERTA, *id, *desde, t),
            }
        }

        d.fis_y(0x0BE, !0x0002);
        for reg in [0x23F, 0x240, 0x241] {
            d.fis_o(reg, 0x07FF);
        }
        for base in [0x840, 0x860, 0x880] {
            for j in 0..4 {
                d.pon_fis(base + j, 0);
            }
        }
        for base in [0x840, 0x860, 0x880] {
            d.pon_fis(base + 0xC, 0);
        }
        d.fis_y(0x800, !0x0003);
        for (imposicion, _) in FRENTE {
            d.pon_fis(imposicion, 0);
        }
        for (reg, v) in [(0x903, 0x20), (0x901, 0x20), (0x20D, 0xB8), (0x94F, 0xC8), (0x070, 0x50), (0x1FF, 0x30)] {
            d.pon_fis(reg, v);
        }
        clasificar(d, CLASE_CCK, CLASE_CCK);
        d.fis_o(0x0B1, 0x0091);
        d.pon_fis(0x32F, 0x0003);
        d.pon_fis(0x077, 0x0010);
        d.pon_fis(0x0B4, 0x0258);
        d.fis_y(0x17E, !0x4000);
        d.pon_fis(0x0B9, 0x0072);

        for desde in [0x14E, 0x15E, 0x16E] {
            d.poner_tabla16(PUERTA, 7, desde, &[0x010F, 0x010F]);
        }
        for (i, (imposicion, valor)) in (0u16..).zip(FRENTE) {
            d.fis_o(valor, 0x0004);
            d.fis_o(imposicion, 0x0004);
            d.fis_y(valor, !0x0001);
            d.fis_o(imposicion, 0x0001);
            d.poner_tabla16(PUERTA, 8, 5 + i * 0x10, &[0]);
            d.fis_y(imposicion, !0x0004);
        }
        d.poner_tabla16(PUERTA, 7, 0x130, &[0x777, 0x111, 0x111, 0x777, 0x111, 0x111, 0x777, 0x111, 0x111]);
        d.poner_tabla16(PUERTA, 7, 0x120, &[0x0777]);
        d.poner_tabla16(PUERTA, 7, 0x124, &[0x0777]);
        for desde in [0x00, 0x10, 0x20] {
            d.poner_tabla16(PUERTA, 8, desde, &[0x02]);
        }
        d.poner_tabla16(PUERTA, 8, 0x08, &[0x8E, 0x96, 0x96, 0x96]);
        d.poner_tabla16(PUERTA, 8, 0x18, &[0x8F, 0x9F, 0x9F, 0x9F]);
        d.poner_tabla16(PUERTA, 8, 0x28, &[0x8F, 0x9F, 0x9F, 0x9F]);
        for desde in [0x0C, 0x1C, 0x2C] {
            d.poner_tabla16(PUERTA, 8, desde, &[2, 2, 2, 2]);
        }
        d.fis_ms(0x280, 0xFF00, 0x3E);
        d.fis_ms(0x283, 0xFF00, 0x3E);
        d.fis_ms(0x541, 0xFF00, 0x46);
        d.fis_ms(0x283, 0xFF00, 0x40);
        for id in [0, 1, 40] {
            d.poner_tabla16(PUERTA, id, 8, &[0x09, 0x0E, 0x13, 0x18]);
        }
        for reg in [0x424, 0x464, 0x4A4] {
            d.fis_ms(reg, 0x003F, 0x000D);
        }
        for reg in [0x860, 0x864, 0x880, 0x884] {
            d.fis_o(reg, 0x0001);
        }
        for (desde, hasta) in [(0x144, 0x14A), (0x154, 0x15A), (0x164, 0x16A)] {
            let mut v = [0u16];
            d.leer_tabla16(PUERTA, 7, desde, &mut v);
            d.poner_tabla16(PUERTA, 7, hasta, &v);
        }

        soltar_deteccion(d)?;
        d.marcas_del_nucleo(!0, TMS_RELOJ_MAC_FISICA)?;
        let amplificadores = AMPLIFICADORES.map(|r| d.fis(r));
        for r in AMPLIFICADORES {
            d.pon_fis(r, 0x0400);
        }
        forzar_secuencia(d, RX_A_TX)?;
        forzar_secuencia(d, VOLVER_A_RECIBIR)?;
        for (r, v) in AMPLIFICADORES.into_iter().zip(amplificadores) {
            d.pon_fis(r, v);
        }
        clasificar(d, 0, 0);

        // La parte CCK (802.11b).
        let mut v = 0x1E1Fu16;
        for i in 0..16 {
            d.pon_fis(0xC88 + i, v);
            v = v.wrapping_sub(0x202);
        }
        let mut v = 0x3E3Fu16;
        for i in 0..16 {
            d.pon_fis(0xC98 + i, v);
            v = v.wrapping_sub(0x202);
        }
        d.pon_fis(0xC38, 0x0668);

        d.poner_tabla32(PUERTA, 26, 0xC0, &tablas::GANANCIAS_FINALES);
        Ok(())
    }

    /// Deja la potencia en manos del chip: mide el detector en reposo, calcula
    /// la curva de cada cadena y le pone el objetivo.
    fn control_de_potencia(&self, d: &D11) -> Result<(), Fallo> {
        aplicar_ganancia_fija(d);
        d.fis_y(ORDEN_DE_POTENCIA[0], !CON_CONTROL);
        let reposo = self.medir_reposo(d)?;

        d.fis_o(MODO_TSSI, 0x0001);
        d.fis_y(ORDEN_DE_POTENCIA[0], !0x8000);
        d.fis_o(TSSI_REPOSO, 0x4000);
        for orden in ORDEN_DE_POTENCIA {
            d.fis_ms(orden, !INDICE_DE_PARTIDA, 0x19);
        }
        d.fis_o(TSSI_REPOSO, 0x8000);
        d.fis_ms(TSSI_REPOSO, !0x003F, u16::from(reposo[0]) & 0x003F);
        d.fis_ms(TSSI_REPOSO, !0x3F00, (u16::from(reposo[1]) << 8) & 0x3F00);
        d.fis_ms(TSSI_REPOSO_2, !0x003F, u16::from(reposo[2]) & 0x003F);
        d.fis_ms(CONTROL_N, !0x00FF, 0x00F0);
        d.fis_ms(CONTROL_N, !0x0700, 0x0300);
        self.poner_objetivo(d);

        for (id, c) in (26u16..).zip(&self.placa.cadenas) {
            let mut curva = [0u16; 64];
            for (i, v) in (0i32..).zip(curva.iter_mut()) {
                let num = 8 * (16 * i32::from(c.b0) + i32::from(c.b1) * i);
                let den = 32768 + i32::from(c.a1) * i;
                let potencia = if den == 0 { -8 } else { ((4 * num + den / 2) / den).max(-8) };
                *v = potencia as u16;
            }
            d.poner_tabla16(PUERTA, id, 0, &curva);
        }

        // El detector de cada cadena, encendido.
        for base in radio::RUTAS {
            d.rad_o(0x08BF, 0x0001);
            d.pon_rad(base | 0x0159, 0x0011);
        }
        d.fis_o(ORDEN_DE_POTENCIA[0], CON_CONTROL);
        Ok(())
    }

    fn poner_objetivo(&self, d: &D11) {
        let [a, b, c] = self.placa.cadenas.map(|c| {
            let maxima = i32::from(c.maxima);
            let pedida = self.limite.map_or(maxima, |l| l - SUMA_DE_CADENAS);
            pedida.clamp(0, maxima) as u16
        });
        d.fis_ms(OBJETIVO, !0x00FF, a);
        d.fis_ms(OBJETIVO, !0xFF00, b << 8);
        d.fis_ms(OBJETIVO_2, !0x00FF, c);
    }

    /// Lo que marca el detector de cada cadena emitiendo silencio.
    fn medir_reposo(&self, d: &D11) -> Result<[u8; 3], Fallo> {
        let guardados = CADENA.map(|base| [d.fis(base), d.fis(base + 6), d.fis(base + 7)]);
        for base in CADENA {
            d.pon_fis(base + 6, 0);
            d.fis_y(base + 7, !0x000F);
            d.fis_o(base, 0x1400);
        }

        // Muestras en cero al generador y a repetirlas.
        const MUESTRAS: u16 = 160;
        d.pon_fis(PUERTA.0, 0x4400);
        for _ in 0..MUESTRAS {
            d.pon_fis(PUERTA.1, 0);
            d.pon_fis(PUERTA.2, 0);
        }
        let multiplicadores: [u16; 3] = [0, 1, 2].map(|i| {
            let mut v = [0u16];
            d.leer_tabla16(PUERTA, 13, 0x63 + i * 4, &mut v);
            v[0]
        });
        d.pon_fis(MUESTRAS_CUANTAS, MUESTRAS - 1);
        d.pon_fis(MUESTRAS_VUELTAS, 0xFFFF);
        d.pon_fis(MUESTRAS_ESPERA, 0);
        let modo = d.fis(MODO_SECUENCIA);
        d.fis_o(MODO_SECUENCIA, 0x0001);
        d.fis_o(MUESTRAS_ORDEN, 0x0001);
        let arrancado = espera::hasta(1_000, || d.fis(ESTADO_SECUENCIA) & 0x0001 == 0);
        d.pon_fis(MODO_SECUENCIA, modo);
        espera::pausa_us(20);
        let reposo = leer_detector(d);

        let estado = d.fis(MUESTRAS_ESTADO);
        if estado & 0x0001 != 0 {
            d.fis_o(MUESTRAS_ORDEN, 0x0002);
        } else if estado & 0x0002 != 0 {
            d.fis_y(IQLOCAL_ORDEN, 0x7FFF);
        }
        d.fis_y(MUESTRAS_ORDEN, !0x0004);
        for (i, v) in (0u16..).zip(multiplicadores) {
            d.poner_tabla16(PUERTA, 13, 0x63 + i * 4, &[v]);
            d.poner_tabla16(PUERTA, 13, 0x67 + i * 4, &[v]);
        }
        reiniciar_cca(d)?;
        for (base, [a, b, c]) in CADENA.into_iter().zip(guardados) {
            d.pon_fis(base, a);
            d.pon_fis(base + 6, b);
            d.pon_fis(base + 7, c);
        }
        if !arrancado {
            return Err(Fallo::protocolo("la capa HT no arrancó el generador de muestras"));
        }
        Ok(reposo)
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
        let Some(c) = usize::from(canal).checked_sub(1).and_then(|i| tablas::CANALES.get(i)) else {
            return Err(comprobar_canal(canal).err().unwrap_or_else(|| Fallo::protocolo("canal sin datos")));
        };
        d.escribir_compartida(shm::CANAL, u16::from(canal));
        radio::sintonizar(d, c);

        // En 2,4 GHz, con la parte CCK fuera del reinicio.
        d.fis_y(BANDA, !0x0001);
        let cabecera = d.r16(PARAMETRO_DE_CABECERA);
        d.w16(PARAMETRO_DE_CABECERA, cabecera | FORZAR_RELOJ_MAC_FISICA);
        d.fis_y(0xC01, !(BBCFG_RSTCCA | BBCFG_RSTRX));
        d.w16(PARAMETRO_DE_CABECERA, cabecera);

        for (reg, &v) in (0x1CE..).zip(&c.banda) {
            d.pon_fis(reg, v);
        }
        clasificar(d, CLASE_OFDM, CLASE_OFDM);
        d.fis_y(0xC0A, !0x0840);
        aplicar_ganancia_fija(d);
        d.fis_y(BBCFG, !BBCFG_RSTRX);
        reiniciar_cca(d)?;
        d.pon_fis(0x17E, 0x3830);
        d.w16(CANAL, u16::from(canal));
        self.canal = canal;
        Ok(())
    }

    pub fn radio(&mut self, d: &D11, encender: bool) -> Result<(), Fallo> {
        if encender == self.encendida {
            return Ok(());
        }
        d.detener()?;
        let r = if encender {
            radio::iniciar(d).and_then(|()| self.cambiar(d, self.canal))
        } else {
            d.fis_y(ORDEN_DE_RADIO, !0x0002);
            Ok(())
        };
        if r.is_ok() {
            self.encendida = encender;
        }
        d.soltar();
        r
    }

    /// La potencia recibida: la mayor de las tres cadenas, de las palabras de
    /// estado.
    pub fn senal(&self, estado: &[u16; 6]) -> i8 {
        let a = (estado[2] >> 8) as u8 as i8;
        let b = estado[3] as u8 as i8;
        let c = (estado[3] >> 8) as u8 as i8;
        a.max(b).max(c)
    }

    /// `dbm` limita la potencia total; `None` deja la máxima de la placa.
    pub fn ajustar_potencia(&mut self, d: &D11, dbm: Option<i8>) -> Result<(), Fallo> {
        self.limite = dbm.map(|v| i32::from(v) * 4);
        d.detener()?;
        self.poner_objetivo(d);
        d.soltar();
        Ok(())
    }
}

fn comprobar_canal(canal: u8) -> Result<(), Fallo> {
    if !(1..=13).contains(&canal) {
        return Err(Fallo::no_soportado(&format!("el canal {canal}: la capa HT va del 1 al 13")));
    }
    Ok(())
}

fn encender_analogica(d: &D11) {
    for (imposicion, valor) in FRENTE {
        d.pon_fis(valor, 0x00CD);
        d.pon_fis(imposicion, 0);
    }
}

fn clasificar(d: &D11, mascara: u16, valor: u16) {
    let v = d.fis(CLASIFICADOR) & CLASES & !mascara | valor & mascara;
    d.fis_ms(CLASIFICADOR, !CLASES, v);
}

/// Ordena a la radio una secuencia y espera a que acabe.
fn forzar_secuencia(d: &D11, disparo: u16) -> Result<(), Fallo> {
    let antes = d.fis(MODO_SECUENCIA);
    d.fis_o(MODO_SECUENCIA, 0x0003);
    d.fis_o(DISPARO_SECUENCIA, disparo);
    let hecha = espera::hasta(200_000, || d.fis(ESTADO_SECUENCIA) & disparo == 0);
    d.pon_fis(MODO_SECUENCIA, antes);
    if !hecha {
        return Err(Fallo::protocolo(format!("la capa HT no acabó la secuencia de radio {disparo:#06x}")));
    }
    Ok(())
}

/// Reinicia la detección de canal ocupado, con el reloj forzado.
fn soltar_deteccion(d: &D11) -> Result<(), Fallo> {
    d.marcas_del_nucleo(!0, FORZAR_RELOJ)?;
    let v = d.fis(BBCFG);
    d.pon_fis(BBCFG, v | BBCFG_RSTCCA);
    espera::pausa_us(1);
    d.pon_fis(BBCFG, v & !BBCFG_RSTCCA);
    d.marcas_del_nucleo(!FORZAR_RELOJ, 0)
}

/// Lo mismo y deja la radio recibiendo.
fn reiniciar_cca(d: &D11) -> Result<(), Fallo> {
    soltar_deteccion(d)?;
    forzar_secuencia(d, VOLVER_A_RECIBIR)
}

/// Las ganancias de envío de la entrada 0xE8 de la tabla 26, para cuando el
/// control de potencia no manda.
fn aplicar_ganancia_fija(d: &D11) {
    let mut v = [0u32];
    d.leer_tabla32(PUERTA, 26, 0xE8, &mut v);
    for i in 0u16..3 {
        d.fis_y(0x908, 0);
        d.poner_tabla16(PUERTA, 7, 0x110 + i, &[(v[0] >> 16) as u16]);
        d.poner_tabla8(PUERTA, 13, 0x63 + i * 4, &[v[0] as u8]);
        d.poner_tabla8(PUERTA, 13, 0x73 + i * 4, &[v[0] as u8]);
    }
}

/// Los seis detectores (dos por cadena), de seis bits con signo. Devuelve el
/// primero de cada cadena.
fn leer_detector(d: &D11) -> [u8; 3] {
    const RESPALDADOS: [u16; 12] =
        [0x911, 0x910, 0x848, 0x841, 0x915, 0x914, 0x868, 0x861, 0x919, 0x918, 0x888, 0x881];
    let antes = RESPALDADOS.map(|r| d.fis(r));
    for ((imposicion, valor), base) in FRENTE.into_iter().zip(radio::RUTAS) {
        d.fis_o(valor, 0x0F00);
        d.fis_o(imposicion, 0x0600);
        d.rad_o(0x08BF, 0x0001);
        d.pon_rad(base | 0x0159, 0x0011);
    }
    let v = DETECTOR.map(|r| {
        let seis = (d.fis(r) & 0x3F) as u8;
        ((seis << 2) as i8 >> 2) as u8
    });
    for (r, x) in RESPALDADOS.into_iter().zip(antes) {
        d.pon_fis(r, x);
    }
    v
}
