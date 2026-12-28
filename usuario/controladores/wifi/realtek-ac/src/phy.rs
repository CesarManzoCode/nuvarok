//! La banda base y la radio: acceso a los registros de la radio, carga de las
//! tablas del fabricante y lo común a todos los chips al programarlas.

use alloc::format;

use controlador::espera::{pausa_ms, pausa_us};
use controlador::fallo::{Causa, Fallo};
use realtek_wifi::Condicion;

use crate::chip::Chip;
use crate::efuse::Efuse;
use crate::equipo::Equipo;
use crate::potencia::Potencias;
use crate::r8814a;
use crate::r8822c;
use crate::r88xxa;
use crate::tx8822c::Correcciones;

pub const RF_TODO: u32 = 0x000f_ffff;

/// Lo que se sabe de la radio de esta tarjeta.
pub struct Radio {
    pub efuse: Efuse,
    pub cond: Condicion,
    /// Tabla de ganancia aparte que piden algunas placas.
    agc_btg: Option<u8>,
    /// Tablas de compensación por temperatura de la placa.
    seguimiento: u8,
    pub potencias: Potencias,
    /// 1 la cadena A, 2 la B, 3 las dos.
    pub antena_tx: u8,
    pub antena_rx: u8,
    pub caminos: usize,
    /// Flujos espaciales: los de `caminos`, o tres en un 8814A cuya placa y
    /// bus los den.
    pub flujos: usize,
    /// En el 8821C, la antena de 2,4 GHz es la compartida con Bluetooth.
    pub btg: bool,
    /// Valores de la banda base de 2,4 GHz que el 8821C guarda para volver a ellos.
    pub filtro_cck: [u32; 3],
    /// Umbrales que el 8814A cambia en el canal 140 y luego repone.
    pub umbrales: [u32; 2],
    /// Lo que midió la última calibración I/Q de los 8723D y 8703B.
    pub iq: Option<[u32; 8]>,
    /// GAPK y DPK del 8822C.
    pub correcciones: Correcciones,
    /// La calibración de continua del 8822C ya hecha, para reponerla.
    pub continua: Option<r8822c::Continua>,
}

impl Radio {
    /// `Err` si la placa (`rfe`) no está en las tablas del fabricante.
    pub fn nueva(e: &Equipo, mut efuse: Efuse) -> Result<Radio, Fallo> {
        // El 8821C lleva el tipo de encapsulado en el byte de la placa.
        let mut paquete = 15;
        let mut btg = false;
        if e.chip() == Chip::R8821c {
            if efuse.rfe & 0x20 != 0 {
                paquete = 1;
            }
            efuse.rfe &= 0x1f;
            btg = matches!(efuse.rfe, 0x2 | 0x4 | 0x7 | 0xa | 0xc | 0xf);
            // Con estas placas, la potencia de 2,4 GHz es la de la segunda cadena.
            if matches!(efuse.rfe, 2 | 4) {
                let b = efuse.potencias[1];
                efuse.potencias[0][..18].copy_from_slice(&b[..18]);
            }
        }
        let sin = || Fallo::nuevo(Causa::NoSoportado, format!("la placa de radio {:#04x} de {} no tiene tablas", efuse.rfe, e.par.nombre));
        let mapa = e.par.contenedor().and_then(|c| c.bloque(30)).ok_or_else(sin)?;
        // {rfe, tabla por tasa, tabla de límites, seguimiento, ganancia btg}.
        let fila = mapa.chunks_exact(8).find(|f| f[0] == efuse.rfe).ok_or_else(sin)?;
        let potencias = Potencias::cargar(e.par, fila[1], fila[2]).ok_or_else(sin)?;
        let intf = match e.regs.via() {
            realtek_wifi::Via::Pcie => 1,
            realtek_wifi::Via::Usb => 2,
            realtek_wifi::Via::Sdio => 4,
        };
        // Los 88xxA comparan la placa como un juego de bits y los tipos de sus
        // amplificadores; el 8812A numera sus cortes desde uno.
        let (corte, placa, tipos, por_bits) = if r88xxa::es(e.chip()) {
            let corte = e.corte + u8::from(e.chip() == Chip::R8812a);
            (corte, efuse.placa_bits, efuse.tipos, true)
        } else {
            (e.corte, efuse.rfe, [0; 4], false)
        };
        let cond = Condicion {
            corte: if corte != 0 { corte } else { 15 },
            paquete,
            intf,
            rfe: placa,
            tipos,
            por_bits,
        };
        // El 8814A tiene cuatro radios; sus tablas las tratan de a dos.
        let caminos = if e.dos_cadenas || e.chip() == Chip::R8814a { usize::from(e.par.cadenas.min(2)) } else { 1 };
        // Por USB 2.0 no le alcanza el bus para el tercero.
        let tres = e.chip() == Chip::R8814a
            && matches!(efuse.opcion_antenas, 0xee | 0xff)
            && !(e.regs.via() == realtek_wifi::Via::Usb && e.regs.bus.velocidad_usb() < 3);
        let flujos = if tres { 3 } else { caminos };
        let antenas = (1u8 << flujos) - 1;
        Ok(Radio {
            efuse,
            cond,
            agc_btg: (fila[4] != 0xff).then_some(fila[4]),
            seguimiento: fila[3],
            potencias,
            antena_tx: antenas,
            antena_rx: antenas,
            caminos,
            flujos,
            btg,
            filtro_cck: [0; 3],
            umbrales: [0; 2],
            iq: None,
            correcciones: Correcciones::default(),
            continua: None,
        })
    }

    pub fn seguimiento_de(&self, e: &Equipo) -> Option<&'static [u8]> {
        e.par.contenedor()?.bloque(0x400 + u16::from(self.seguimiento))
    }
}

/// Escribe `valor` en el campo `mascara` de un registro.
pub fn campo(e: &mut Equipo, registro: u32, mascara: u32, valor: u32) {
    e.regs.poner_campo32(registro, mascara, valor);
}

/// Lo mismo en los bloques de las dos cadenas (0xCxx y 0xExx).
pub fn campo_ab(e: &mut Equipo, registro: u32, mascara: u32, valor: u32) {
    e.regs.poner_campo32(registro, mascara, valor);
    e.regs.poner_campo32(registro + 0x200, mascara, valor);
}

/// Una tanda de (registro, campo, valor).
pub fn aplicar(e: &mut Equipo, pasos: &[(u32, u32, u32)]) {
    for &(registro, mascara, valor) in pasos {
        e.regs.poner_campo32(registro, mascara, valor);
    }
}

/// Lee un registro de la radio: por la ventana directa o, en los chips que no
/// la tienen, pidiéndolo por la interfaz serie.
pub fn leer_rf(e: &mut Equipo, camino: usize, dir: u32, mascara: u32) -> u32 {
    let mascara = mascara & RF_TODO;
    match e.chip() {
        Chip::R8723d | Chip::R8703b => leer_rf_serie(e, camino & 1, dir & 0xff, mascara),
        Chip::R8812a | Chip::R8821a => leer_rf_xxa(e, camino & 1, dir & 0xff, mascara),
        _ => {
            let base = e.par.rf_base[camino & 3];
            e.regs.campo32(base + ((dir & 0xff) << 2), mascara)
        }
    }
}

/// La lectura serie de los 8723: se pide la dirección, se da un flanco en la
/// cadena A y se recoge el dato.
fn leer_rf_serie(e: &mut Equipo, camino: usize, dir: u32, mascara: u32) -> u32 {
    // (control 1, control 2, dato, dato por PI).
    const PUERTOS: [(u32, u32, u32, u32); 2] = [(0x820, 0x824, 0x8a0, 0x8b8), (0x828, 0x82c, 0x8a4, 0x8bc)];
    let (uno, dos, dato, dato_pi) = PUERTOS[camino & 1];
    let v = e.regs.l32(dos);
    e.regs.e32(dos, (v & !0x7f80_0000) | dir << 23);
    let flanco = e.regs.l32(PUERTOS[0].1);
    e.regs.e32(PUERTOS[0].1, flanco & !0x8000_0000);
    e.regs.e32(PUERTOS[0].1, flanco | 0x8000_0000);
    pausa_us(120);
    let origen = if e.regs.l32(uno) & (1 << 8) != 0 { dato_pi } else { dato };
    e.regs.campo32(origen, mascara)
}

/// La de los 8812A y 8821A.
fn leer_rf_xxa(e: &mut Equipo, camino: usize, dir: u32, mascara: u32) -> u32 {
    let es_8812a = e.chip() == Chip::R8812a;
    // El corte del 8812A se cuenta desde uno.
    let corte_c = e.corte + u8::from(es_8812a) == 2;
    // En el 8812A hay que quitar la escucha del canal mientras se lee.
    let sin_escucha = dir != 0 && es_8812a && !corte_c;
    if sin_escucha {
        e.regs.poner32(0x0838, 1 << 3);
    }
    let por_pi = e.regs.l32(if camino == 0 { 0x0c00 } else { 0x0e00 }) & 0x4 != 0;
    e.regs.poner_campo32(0x08b0, 0xff, dir);
    if !es_8812a || corte_c {
        pausa_us(20);
    }
    let origen = match (por_pi, camino) {
        (false, 0) => 0x0d08,
        (false, _) => 0x0d48,
        (true, 0) => 0x0d04,
        (true, _) => 0x0d44,
    };
    let v = e.regs.campo32(origen, mascara);
    if sin_escucha {
        e.regs.quitar32(0x0838, 1 << 3);
    }
    v
}

/// Por la interfaz serie, como escriben los 8822B y 8821C (y el registro 0 del
/// 8822C); o directo a la ventana de la radio.
pub fn escribir_rf(e: &mut Equipo, camino: usize, dir: u32, mascara: u32, valor: u32) {
    let dir = dir & 0xff;
    let mascara = mascara & RF_TODO;
    if e.chip() == Chip::R8822c && dir != 0 {
        let base = e.par.rf_base[camino & 3];
        e.regs.poner_campo32(base + (dir << 2), mascara, valor);
        pausa_us(1);
        return;
    }
    let dato = if mascara != RF_TODO {
        let antes = leer_rf(e, camino, dir, RF_TODO);
        (antes & !mascara) | ((valor << mascara.trailing_zeros()) & mascara)
    } else {
        valor
    };
    let serie = e.par.rf_serie[camino & 3];
    e.regs.e32(serie, ((dir << 20) | (dato & RF_TODO)) & 0x0fff_ffff);
    pausa_us(13);
}

fn bloque(e: &Equipo, n: u16) -> Option<&'static [u8]> {
    e.par.contenedor().and_then(|c| c.bloque(n))
}

fn falta(que: &str) -> Fallo {
    Fallo::protocolo(format!("falta la tabla de {}", que))
}

/// Carga las tablas de MAC, banda base, ganancia y radio.
pub fn tablas(e: &mut Equipo, r: &Radio) -> Result<(), Fallo> {
    tabla_mac(e, r)?;
    tablas_de_radio(e, r)
}

pub fn tabla_mac(e: &mut Equipo, r: &Radio) -> Result<(), Fallo> {
    let mac = bloque(e, 1).ok_or_else(|| falta("MAC"))?;
    r.cond.recorrer(mac, |dir, dato| e.regs.e8(dir, dato as u8));
    e.regs.comprobar("cargar la tabla del MAC")
}

/// Las de banda base, ganancia y radio.
pub fn tablas_de_radio(e: &mut Equipo, r: &Radio) -> Result<(), Fallo> {
    let bb = bloque(e, 2).ok_or_else(|| falta("banda base"))?;
    r.cond.recorrer(bb, |dir, dato| match dir {
        0xfe => pausa_ms(50),
        0xfd => pausa_ms(5),
        0xfc => pausa_ms(1),
        0xfb => pausa_us(50),
        0xfa => pausa_us(5),
        0xf9 => pausa_us(1),
        _ => e.regs.e32(dir, dato),
    });
    let agc = bloque(e, 3).ok_or_else(|| falta("ganancia"))?;
    r.cond.recorrer(agc, |dir, dato| e.regs.e32(dir, dato));
    if let Some(n) = r.agc_btg {
        let t = bloque(e, 0x100 + u16::from(n)).ok_or_else(|| falta("ganancia con Bluetooth"))?;
        r.cond.recorrer(t, |dir, dato| e.regs.e32(dir, dato));
    }
    if let Some(rfk) = bloque(e, 8) {
        e.regs.poner_campo32(0x1e24, 1 << 17, 1);
        e.regs.poner32(0x1cd0, (1 << 28) | (1 << 29) | (1 << 30));
        e.regs.quitar32(0x1cd0, 1 << 31);
        r.cond.recorrer(rfk, |dir, dato| e.regs.e32(dir, dato));
    }
    // El 8814A carga sus cuatro radios aunque use dos flujos.
    let radios = if e.chip() == Chip::R8814a { r8814a::CADENAS_RF } else { r.caminos };
    for camino in 0..radios {
        let t = bloque(e, 4 + camino as u16).ok_or_else(|| falta("radio"))?;
        r.cond.recorrer(t, |dir, dato| match dir {
            0xffe => pausa_ms(50),
            0xfe => pausa_us(100),
            _ => {
                escribir_rf(e, camino, dir, RF_TODO, dato);
                pausa_us(1);
            }
        });
    }
    e.regs.comprobar("cargar las tablas de la radio")
}
