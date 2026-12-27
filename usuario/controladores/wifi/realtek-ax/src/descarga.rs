//! La carga del firmware en los chips 802.11ax: se enciende lo justo de la
//! memoria de paquetes, se para el procesador del chip, se le pide que espere
//! una imagen y se le manda la cabecera y las secciones por la cola de órdenes.

use alloc::format;
use alloc::vec::Vec;

use controlador::espera;
use controlador::fallo::{Causa, Fallo};
use realtek_wifi::{Regs, Via};

use crate::archivo::{Imagen, PARTE_AX};
use crate::chip::{Chip, Parametros, RepartoCarga};
use crate::transporte::Bus;

const FUNCIONES_PLATAFORMA: u32 = 0x0088;
const CONTROL_FIRMWARE: u32 = 0x01e0;
const PUERTA_INDIRECTA: u32 = 0x0c04;
const DATO_INDIRECTO: u32 = 0x4_0000;
/// Memoria local del procesador del chip, donde está su perro guardián.
const MEMORIA_PROCESADOR: u32 = 0x1800_3000;

const TIPO_H2C: u32 = 13;
const TIPO_FIRMWARE: u32 = 14;

fn es_885xb(chip: Chip) -> bool {
    matches!(chip, Chip::R8852b | Chip::R8852bt | Chip::R8851b)
}

/// Pone delante el descriptor de la cola de órdenes.
fn con_descriptor(r: &Regs<Bus>, par: &Parametros, carga: &[u8], es_firmware: bool) -> Vec<u8> {
    let largo_desc = if par.orden_corta { 16 } else { 24 };
    let mut largo = carga.len();
    // Por USB, una transferencia múltiplo de 512 bytes no se termina sola.
    let relleno = if r.via() == Via::Usb && (largo + largo_desc) % 512 == 0 { 4 } else { 0 };
    largo += relleno;
    let mut p = alloc::vec![0u8; largo_desc];
    let palabras: [(usize, u32); 2] = if par.orden_corta {
        let tipo = if es_firmware { TIPO_FIRMWARE } else { TIPO_H2C };
        [(0, largo as u32 | tipo << 24), (4, 0)]
    } else {
        // Canal 12 y, para las partes de la imagen, la marca de carga.
        [(0, 12 << 16 | u32::from(es_firmware) << 20), (8, largo as u32)]
    };
    for (i, v) in palabras {
        if let Some(b) = p.get_mut(i..i + 4) {
            b.copy_from_slice(&v.to_le_bytes());
        }
    }
    p.extend_from_slice(carga);
    p.resize(p.len() + relleno, 0);
    p
}

/// La memoria de paquetes con el reparto de carga y el control de flujo solo
/// para las órdenes.
fn memoria_de_carga(r: &mut Regs<Bus>, chip: Chip, rep: &RepartoCarga) -> Result<(), Fallo> {
    let dle: u32 = 1 << 26 | 1 << 23;
    r.quitar32(0x8400, dle);
    r.poner32(0x8404, if chip == Chip::R8851b { dle | 1 << 9 } else { dle });

    // Páginas de 64 bytes en WDE y de 128 en PLE, que empieza donde acaba WDE
    // (en unidades de 8 KB).
    let v = r.l32(0x8c08);
    r.e32(0x8c08, (v & !(0x3 | 0x3f00 | 0x1fff_0000)) | u32::from(rep.wde.0) << 16);
    let borde = (u32::from(rep.wde.0) + u32::from(rep.wde.1)) * 64 / 0x2000;
    let v = r.l32(0x9008);
    r.e32(0x9008, (v & !(0x3 | 0x3f00 | 0x1fff_0000)) | 0x1 | (borde & 0x3f) << 8 | u32::from(rep.ple.0) << 16);

    // Cuotas WDE: interfaz, procesador, entrada y entrada/salida del procesador.
    r.e32(0x8c40, 0);
    r.e32(0x8c44, u32::from(rep.wde_wcpu));
    r.e32(0x8c4c, 0);
    r.e32(0x8c50, 0);
    let cuantas = if chip == Chip::R8852c { 12 } else { 11 };
    for (i, (min, max)) in rep.ple_min.iter().zip(rep.ple_max).enumerate().take(cuantas) {
        r.e32(0x9040 + 4 * i as u32, u32::from(*min) | u32::from(max) << 16);
    }
    r.poner32(0x8400, dle);
    r.esperar32("preparar la memoria de paquetes (WDE)", 2_000, 0x8d00, 0x3, 0x3)?;
    r.esperar32("preparar la memoria de paquetes (PLE)", 2_000, 0x9100, 0x3, 0x3)?;

    let (control, paginas) = if chip == Chip::R8852c { (0x1700, 0x1704) } else { (0x8a00, 0x8a04) };
    r.quitar32(control, 0x9);
    r.e32(paginas, 40 << 16);
    r.poner_campo32(control, 0xc00, 0);
    r.poner32(control, 0x8);
    r.comprobar("preparar el control de flujo de las órdenes")
}

/// Enciende el motor de envío, la memoria de paquetes y el enlace.
fn preparar_mac(r: &mut Regs<Bus>, par: &Parametros, corte: u8) -> Result<(), Fallo> {
    let chip = par.chip;
    let rep = par.carga.as_ref().ok_or_else(|| Fallo::no_soportado("la carga del firmware de este chip"))?;
    r.poner32(if chip == Chip::R8852c { 0x7880 } else { 0x8380 }, 0x3);

    // MAC, DMAC, repartidor y búfer de paquetes (el 8852C, además, su motor).
    let mut funciones: u32 = 1 << 30 | 1 << 29 | 1 << 22 | 1 << 18;
    if chip == Chip::R8852c {
        funciones |= 1 << 14;
    }
    r.e32(0x8400, funciones);
    let reloj = if matches!(chip, Chip::R8851b | Chip::R8852bt) { 1 << 18 | 1 << 9 } else { 1 << 18 };
    r.e32(0x8404, reloj);
    if chip == Chip::R8852c {
        let modo: u32 = if r.via() == Via::Usb { 2 << 18 } else { 0 };
        let v = r.l32(0x1000);
        r.e32(0x1000, (v & !(0x3 << 18 | 1 << 17)) | 1 << 7 | 1 << 15 | modo);
        r.quitar32(0x1010, 0x0007_ff00);
        r.quitar32(0x11c0, 0x3);
        r.poner32(FUNCIONES_PLATAFORMA, 1 << 3);
    }
    r.comprobar("encender el motor de envío")?;
    memoria_de_carga(r, chip, rep)?;
    Bus::preparar(r, chip, corte)
}

/// Para el procesador del chip y su perro guardián.
fn parar_procesador(r: &mut Regs<Bus>, chip: Chip) -> Result<(), Fallo> {
    r.quitar32(FUNCIONES_PLATAFORMA, 1 << 1);
    r.quitar32(CONTROL_FIRMWARE, 0x7);
    r.quitar32(0x0008, 1 << 14);
    if es_885xb(chip) {
        r.quitar32(FUNCIONES_PLATAFORMA, 1 << 2);
        r.poner32(FUNCIONES_PLATAFORMA, 1 << 2);
    } else {
        r.e32(PUERTA_INDIRECTA, MEMORIA_PROCESADOR + 0x40);
        r.e32(DATO_INDIRECTO, 0);
        r.e32(PUERTA_INDIRECTA, MEMORIA_PROCESADOR + 0x44);
        let v = r.l32(DATO_INDIRECTO);
        r.e32(PUERTA_INDIRECTA, MEMORIA_PROCESADOR + 0x44);
        r.e32(DATO_INDIRECTO, (v | 1 << 8) & !1);
    }
    r.quitar32(FUNCIONES_PLATAFORMA, 1);
    r.poner32(FUNCIONES_PLATAFORMA, 1);
    r.comprobar("parar el procesador del chip")
}

/// Arranca el procesador a la espera de una imagen.
fn esperar_imagen(r: &mut Regs<Bus>, chip: Chip) -> Result<(), Fallo> {
    if r.l32(FUNCIONES_PLATAFORMA) & (1 << 1) != 0 {
        return Err(Fallo::protocolo("el procesador del chip sigue en marcha"));
    }
    for d in [0x01f4, 0x01f8, 0x0160, 0x0164, 0x0168, 0x016c] {
        r.e32(d, 0);
    }
    r.poner32(0x0008, 1 << 14);
    let v = r.l32(CONTROL_FIRMWARE);
    r.e32(CONTROL_FIRMWARE, (v & !(0x7 | 0x7 << 5)) | 0x1);
    if es_885xb(chip) {
        r.poner_campo32(0x0c00, 0x3 << 16, 0x2);
    }
    let razon = r.l16(0x01e6);
    r.e16(0x01e6, razon & !0x7);
    r.poner32(FUNCIONES_PLATAFORMA, 1 << 1);
    r.comprobar("pedir al chip que espere el firmware")
}

/// El estado que publica el chip mientras recibe la imagen.
fn estado_de_carga(r: &mut Regs<Bus>) -> u8 {
    r.l8(CONTROL_FIRMWARE) >> 5
}

fn motivo(estado: u8) -> &'static str {
    match estado {
        2 => "la suma de comprobación no cuadra",
        3 => "el chip rechazó la firma",
        4 => "la imagen no es para este corte del chip",
        _ => "el procesador no terminó de arrancar",
    }
}

fn mandar_imagen(r: &mut Regs<Bus>, par: &Parametros, imagen: &Imagen) -> Result<(), Fallo> {
    let plazo_camino = if r.via() == Via::Usb { 3_200 } else { 400_000 };
    r.esperar8("esperar la cola de órdenes del firmware", plazo_camino, CONTROL_FIRMWARE, 1 << 1, 1 << 1)?;

    // Cabecera de orden: categoría MAC, clase de carga, función «cabecera».
    let mut orden = Vec::with_capacity(8 + imagen.cabecera.len());
    orden.extend_from_slice(&(1u32 | 3 << 2).to_le_bytes());
    orden.extend_from_slice(&((imagen.cabecera.len() + 8) as u32 & 0x3fff).to_le_bytes());
    orden.extend_from_slice(&imagen.cabecera);
    let paquete = con_descriptor(r, par, &orden, false);
    r.bus.mandar(paquete)?;

    r.esperar8("esperar a que el chip admita la imagen", plazo_camino, CONTROL_FIRMWARE, 1 << 2, 1 << 2)?;
    r.e32(0x0160, 0);
    r.e32(0x0164, 0);

    for (i, s) in imagen.secciones.iter().enumerate() {
        let datos = imagen.seccion(s).ok_or_else(|| Fallo::protocolo("una sección del firmware se sale del archivo"))?;
        for parte in datos.chunks(PARTE_AX) {
            let paquete = con_descriptor(r, par, parte, true);
            r.bus.mandar(paquete).map_err(|f| f.en(&format!("mandar la sección {} del firmware", i)))?;
        }
    }
    r.comprobar("mandar el firmware")
}

fn intento(r: &mut Regs<Bus>, par: &Parametros, imagen: &Imagen) -> Result<(), Fallo> {
    parar_procesador(r, par.chip)?;
    esperar_imagen(r, par.chip)?;
    mandar_imagen(r, par, imagen)?;
    espera::pausa_ms(5);
    let mut estado = 0;
    let listo = espera::hasta(400_000, || {
        estado = estado_de_carga(r);
        matches!(estado, 2 | 3 | 4 | 7)
    });
    r.comprobar("esperar el arranque del firmware")?;
    if listo && estado == 7 {
        return Ok(());
    }
    Err(Fallo::nuevo(
        Causa::PlazoVencido,
        format!(
            "el firmware no arrancó: {} (estado {}, control {:#x}, arranque {:#x})",
            motivo(estado),
            estado,
            r.l32(CONTROL_FIRMWARE),
            r.l32(0x01e4)
        ),
    ))
}

/// Carga la imagen en el chip recién encendido. Como el fabricante, se intenta
/// hasta cinco veces.
pub fn cargar(r: &mut Regs<Bus>, par: &Parametros, corte: u8, imagen: &Imagen) -> Result<(), Fallo> {
    preparar_mac(r, par, corte)?;
    let mut ultimo = Fallo::protocolo("sin intentos");
    for _ in 0..5 {
        match intento(r, par, imagen) {
            Ok(()) => return Ok(()),
            Err(f) if f.causa == Causa::Ausente => return Err(f),
            Err(f) => ultimo = f,
        }
    }
    Err(ultimo)
}
