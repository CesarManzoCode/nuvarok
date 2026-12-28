//! El puerto del MAC que lleva la red propia (siempre el 0, en el MAC de su
//! banda): su modo, los
//! tiempos alrededor de cada baliza, el reloj (TSF), y las tablas de envío que
//! se ponen a cero al crear un MACID.

use controlador::espera;
use controlador::fallo::Fallo;
use realtek_wifi::Regs;

use crate::red::{RED_INFRAESTRUCTURA, RED_NINGUNA, RED_PUNTO};
use crate::transporte::Bus;

const CONFIGURACION: u32 = 0xc400;
const PROHIBIR_TBTT: u32 = 0xc404;
const AREA_BALIZA: u32 = 0xc408;
const ADELANTO_BALIZA: u32 = 0xc40c;
const ADELANTO_TBTT: u32 = 0xc40e;
const JUNTAR_TBTT: u32 = 0xc412;
const INTERVALO: u32 = 0xc414;
const DTIM: u32 = 0xc426;
const CUENTA_BALIZA: u32 = 0xc434;
const TSF_BAJA: u32 = 0xc438;
const TSF_ALTA: u32 = 0xc43c;
const TIRAR_BALIZA: u32 = 0xc560;
const VARIOS_BSSID: u32 = 0xc568;
const VENTANA_ALTA: u32 = 0xc590;
const TIRAR_GRUPO: u32 = 0xc63c;
const COLOR: u32 = 0xc6a0;
const SELLO_TSF: u32 = 0xca08;
const AID_BALIZAS: u32 = 0xce84;

// Bits de la configuración del puerto.
const INFORMA_BALIZA_RECIBIDA: u32 = 1 << 0;
const INFORMA_BALIZA_ENVIADA: u32 = 1 << 1;
const EN_MARCHA: u32 = 1 << 2;
const SIGUE_TSF: u32 = 1 << 3;
const SOLO_SU_BSSID: u32 = 1 << 4;
const REINICIAR_TSF: u32 = 1 << 5;
const MODO: u32 = 0x3 << 10;
const EMITE_BALIZA: u32 = 1 << 12;
const PROHIBE_EN_TBTT: u32 = 1 << 13;
const SEPARAR: u32 = 1 << 16;

#[derive(Clone, Copy)]
pub struct Puerto {
    /// Los 802.11be llevan los registros del puerto en otro sitio.
    pub be: bool,
    /// El MAC: 1 solo para el segundo enlace.
    pub mac: u8,
    /// `red::RED_*`.
    pub red: u32,
    /// En unidades de 1024 µs.
    pub intervalo: u16,
    pub dtim: u8,
    pub color: u8,
}

/// Cuánto más allá están los registros del segundo MAC.
const SEGUNDO_MAC: u32 = 0x4000;

/// Dónde está en los 802.11be el registro que en los 802.11ax está en `ax`.
fn donde(p: (bool, u8), ax: u32) -> u32 {
    let (be, mac) = p;
    if !be {
        return ax;
    }
    ax + SEGUNDO_MAC * u32::from(mac) + match ax {
        TIRAR_GRUPO | COLOR => 0x4200,
        SELLO_TSF => 0x4400,
        AID_BALIZAS => 0x4600,
        _ => 0x4000,
    }
}

fn campo16(r: &mut Regs<Bus>, d: u32, mascara: u16, valor: u16) {
    let v = r.l16(d);
    r.e16(d, v & !mascara | (valor << mascara.trailing_zeros() & mascara));
}

/// Deja de emitir la baliza y vacía su cola.
fn tirar_balizas(r: &mut Regs<Bus>, be: (bool, u8)) {
    r.poner32(donde(be, TIRAR_BALIZA), 1);
    r.poner_campo32(donde(be, PROHIBIR_TBTT), 0x0000_00ff, 1);
    r.poner_campo32(donde(be, AREA_BALIZA), 0x0fff_0000, 0);
    r.poner_campo32(donde(be, PROHIBIR_TBTT), 0x0fff_0000, 0);
    r.poner_campo32(donde(be, ADELANTO_BALIZA), 0x0000_0fff, 2);
    campo16(r, donde(be, ADELANTO_TBTT), 0x0fff, 1);
    r.poner_campo32(donde(be, INTERVALO), 0x0000_ffff, 1);
    r.poner32(donde(be, CONFIGURACION), EMITE_BALIZA);
    espera::pausa_ms(2);
    r.quitar32(donde(be, TIRAR_BALIZA), 1);
    r.quitar32(donde(be, CONFIGURACION), PROHIBE_EN_TBTT);
    espera::pausa_ms(2);
}

fn parar(r: &mut Regs<Bus>, anterior: Puerto) {
    let be = (anterior.be, anterior.mac);
    if r.l32(donde(be, CONFIGURACION)) & EN_MARCHA == 0 {
        return;
    }
    if anterior.red == RED_PUNTO {
        tirar_balizas(r, be);
    }
    // La baliza en curso termina.
    espera::pausa_ms(u64::from(anterior.intervalo.min(1000)) + 1);
    r.quitar32(donde(be, CONFIGURACION), EN_MARCHA | SEPARAR);
    r.poner32(donde(be, CONFIGURACION), REINICIAR_TSF);
    r.e32(donde(be, CUENTA_BALIZA), 0);
}

/// Deja el puerto parado.
pub fn apagar(r: &mut Regs<Bus>, anterior: Puerto) -> Result<(), Fallo> {
    parar(r, anterior);
    let be = (anterior.be, anterior.mac);
    r.quitar32(donde(be, CONFIGURACION), PROHIBE_EN_TBTT | SEPARAR | SOLO_SU_BSSID | SIGUE_TSF | EMITE_BALIZA | MODO);
    r.comprobar("apagar el puerto")
}

/// Pone el puerto según lo que es ahora la interfaz. `anterior`: lo que era.
pub fn actualizar(r: &mut Regs<Bus>, anterior: Puerto, p: Puerto) -> Result<(), Fallo> {
    parar(r, anterior);
    let be = (p.be, p.mac);
    let poner = |r: &mut Regs<Bus>, bits: u32, si: bool| {
        if si { r.poner32(donde(be, CONFIGURACION), bits) } else { r.quitar32(donde(be, CONFIGURACION), bits) }
    };
    let punto = p.red == RED_PUNTO;
    let unida = p.red == RED_INFRAESTRUCTURA;
    r.quitar32(donde(be, CONFIGURACION), INFORMA_BALIZA_ENVIADA | INFORMA_BALIZA_RECIBIDA);
    r.poner_campo32(donde(be, CONFIGURACION), MODO, p.red);
    poner(r, PROHIBE_EN_TBTT | SEPARAR, p.red != RED_NINGUNA);
    poner(r, SOLO_SU_BSSID, unida);
    poner(r, SIGUE_TSF, unida);
    poner(r, EMITE_BALIZA, punto);
    let intervalo = if p.intervalo == 0 { 100 } else { p.intervalo };
    r.poner_campo32(donde(be, INTERVALO), 0x0000_ffff, u32::from(intervalo));
    // Como punto, las tramas de grupo tienen 16 turnos tras el DTIM.
    r.e8(donde(be, VENTANA_ALTA), if punto { 16 } else { 0 });
    // El chip lleva la cuenta del DTIM en el TIM de las balizas.
    r.poner8(donde(be, SELLO_TSF), 0x03);
    campo16(r, donde(be, DTIM), 0xff00, u16::from(p.dtim.max(1)));
    r.poner_campo32(donde(be, PROHIBIR_TBTT), 0x0000_00ff, 2);
    r.poner_campo32(donde(be, PROHIBIR_TBTT), 0x0fff_0000, 200);
    r.poner_campo32(donde(be, AREA_BALIZA), 0x0fff_0000, 0);
    campo16(r, donde(be, ADELANTO_TBTT), 0x0fff, 5);
    campo16(r, donde(be, JUNTAR_TBTT), 0xff00, 1);
    r.poner_campo32(donde(be, COLOR), 0x3f, u32::from(p.color & 0x3f));
    if !punto {
        r.quitar32(donde(be, VARIOS_BSSID), 0x00ff_fffe);
    }
    r.quitar32(donde(be, TIRAR_GRUPO), 1 << 16 | 1);
    r.poner32(donde(be, CONFIGURACION), EN_MARCHA);
    espera::pausa_us(20);
    r.poner_campo32(donde(be, ADELANTO_BALIZA), 0x0000_0fff, 160);
    r.poner_campo32(donde(be, AID_BALIZAS), 0x0000_07ff, 0);
    r.comprobar("configurar el puerto de la red")
}

/// El reloj del punto, en µs.
pub fn tsf(r: &mut Regs<Bus>, be: bool) -> Option<u64> {
    let be = (be, 0);
    let mut alta = r.l32(donde(be, TSF_ALTA));
    let mut baja = r.l32(donde(be, TSF_BAJA));
    // Si la baja dio la vuelta entre las dos lecturas, se repite.
    let otra = r.l32(donde(be, TSF_ALTA));
    if otra != alta {
        alta = otra;
        baja = r.l32(donde(be, TSF_BAJA));
    }
    r.comprobar("leer el TSF").ok()?;
    Some(u64::from(alta) << 32 | u64::from(baja))
}

/// Pone a cero las entradas de un MACID en las tablas de envío del MAC, antes
/// de crearlo. Con arranque seguro las lleva el propio chip.
pub fn limpiar_tablas(r: &mut Regs<Bus>, macid: u8) -> Result<(), Fallo> {
    const DIRECCION: u32 = 0x0c04;
    const VENTANA: u32 = 0x4_0000;
    let datos = 0x1880_0000 + (u32::from(macid) << 4);
    for i in 0..4 {
        r.e32(DIRECCION, datos + 4 * i);
        r.e32(VENTANA, 0);
    }
    // La de control, con los valores que trae de fábrica.
    r.e32(DIRECCION, 0x1884_0000 + u32::from(macid) * 32);
    let inicial = [0x4, 0x400a_0004, 0, 0, 0, 0x0e43_000b, 0, 0x000b_8109];
    for (i, v) in inicial.into_iter().enumerate() {
        r.e32(VENTANA + 4 * i as u32, v);
    }
    r.comprobar("limpiar las tablas de envío de un MACID")
}

/// En los 802.11be: si la red es HE y no EHT, se apagan las respuestas EHT a
/// las tramas de disparo.
pub fn disparo_eht(r: &mut Regs<Bus>, solo_he: bool, mac: u8) -> Result<(), Fallo> {
    r.poner_campo32(0x1_1040 + SEGUNDO_MAC * u32::from(mac), 1 << 24, u32::from(solo_he));
    r.comprobar("ajustar las respuestas a las tramas de disparo")
}

/// El color de la red y el AID propio, que la banda base mira en HE.
pub fn color_bss(r: &mut Regs<Bus>, be: bool, color: u8, aid: u16, banda: u8) -> Result<(), Fallo> {
    // Registro de la banda base: válido, color y AID. En los 802.11be la marca
    // de válido va en otro registro.
    const MAPA: u32 = 0x1_43b0;
    const MAPA_BE: u32 = 0x2_4eb0;
    if be {
        // La segunda banda base tiene esta página 0x1000 más allá.
        let paso = 0x1000 * u32::from(banda);
        r.poner32(0x2_4ebc + paso, 1 << 2);
        r.poner_campo32(MAPA_BE + paso, 0x3f << 22, u32::from(color));
        r.poner_campo32(MAPA_BE + paso, 0x7ff << 11, u32::from(aid));
        return r.comprobar("poner el color de la red");
    }
    r.poner_campo32(MAPA, 1 << 28, 1);
    r.poner_campo32(MAPA, 0x3f << 22, u32::from(color));
    r.poner_campo32(MAPA, 0x7ff << 11, u32::from(aid));
    r.comprobar("poner el color de la red")
}
