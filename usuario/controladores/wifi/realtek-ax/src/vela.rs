//! Despertar por la red (802.11ax y 8922A, por PCIe). Al dormir el equipo se cambia el
//! firmware por el de vela, se le repite la conexión con sus claves, se le dice
//! con qué despertar (paquete mágico, patrones, pérdida del punto) y que renueve
//! él la clave de grupo, y se deja el chip en D3 con la PME armada. Al volver se
//! lee la causa y el chip se arranca de nuevo.

use alloc::format;
use alloc::vec::Vec;

use controlador::fallo::{Causa, Con, Fallo};
use controlador::familias::wifi::{Cifrado, Despertar, Mac};
use realtek_wifi::Regs;

use crate::chip::Chip;
use crate::red::Firmware;
use crate::transporte::Bus;

/// Las clases de imagen de vela en el archivo de firmware.
pub const CLASES: [u8; 1] = [3];
const PATRONES: usize = 18;
const LARGO_PATRON: usize = 128;
/// La clase de las órdenes de vela, entre las del MAC.
const CLASE: u32 = 0x1;
/// Los números de las tramas que el firmware contesta solo, detrás de las del
/// ahorro de los dos enlaces.
const TRAMA_ARP: u8 = 6;
const TRAMA_SALUDO: u8 = 7;

/// Un patrón como lo compara el chip: máscara de bytes desde la cabecera LLC y
/// suma de lo que la máscara deja.
struct Patron {
    mascara: [u32; 4],
    suma: u16,
    uno: bool,
    grupo: bool,
    difusion: bool,
}

fn suma(datos: &[u8]) -> u16 {
    let mut crc: u16 = 0xffff;
    for &d in datos {
        for i in 0..8 {
            let entra = (crc >> 15) ^ u16::from(d >> i) & 1;
            let b12 = (crc >> 11 & 1) ^ entra;
            let b5 = (crc >> 4 & 1) ^ entra;
            crc = (crc << 1 & !(1 | 1 << 5 | 1 << 12)) | entra | b5 << 5 | b12 << 12;
        }
    }
    !crc
}

/// Los patrones vienen sobre la trama Ethernet; el chip ve la trama 802.11 desde
/// la LLC, seis bytes antes del tipo, y no compara las direcciones.
fn patron(desde: u16, mascara: &[u8], bytes: &[u8], propia: Mac) -> Result<Patron, Fallo> {
    let desde = usize::from(desde);
    if bytes.is_empty() || desde.saturating_add(bytes.len()) > LARGO_PATRON {
        return Err(Fallo::no_soportado("un patrón para despertar vacío o de más de 128 bytes"));
    }
    let mut trama = [0u8; LARGO_PATRON];
    let mut mira: u128 = 0;
    for (n, &v) in bytes.iter().enumerate() {
        if mascara.get(n / 8).is_some_and(|m| m >> (n % 8) & 1 != 0)
            && let Some(t) = trama.get_mut(desde + n)
        {
            *t = v;
            mira |= 1 << (desde + n);
        }
    }
    // La clase de destino sale de los bytes que se miran de él.
    let en_destino = (mira & 0x3f) as u8;
    let mut destino = [0u8; 6];
    destino.copy_from_slice(&trama[..6]);
    let difusion = destino == [0xff; 6];
    let grupo = !difusion && destino[0] & 1 != 0;
    let uno = !difusion && !grupo && destino == propia && en_destino == 0x3f;
    if !difusion && !grupo && !uno && en_destino != 0 {
        return Err(Fallo::no_soportado("un patrón para despertar dirigido a otra estación"));
    }
    let hw = mira >> 6 & !0x3f;
    let mut palabras = [0u32; 4];
    for (i, p) in palabras.iter_mut().enumerate() {
        *p = (hw >> (32 * i)) as u32;
    }
    let contenido: Vec<u8> =
        trama.iter().enumerate().skip(12).filter(|(i, _)| mira >> i & 1 != 0).map(|(_, &v)| v).collect();
    Ok(Patron { mascara: palabras, suma: suma(&contenido), uno, grupo, difusion })
}

fn algoritmo(c: Cifrado) -> Result<u8, Fallo> {
    Ok(match c {
        Cifrado::Ccmp128 => 6,
        Cifrado::Ccmp256 => 7,
        Cifrado::Gcmp128 => 8,
        Cifrado::Gcmp256 => 9,
        _ => return Err(Fallo::no_soportado("despertar con ese cifrado")),
    })
}

/// El vector de inicialización como va en la cabecera de la trama.
fn vector(numero: u64, indice: u8) -> [u8; 8] {
    let n = numero.to_le_bytes();
    [n[0], n[1], 0, 1 << 5 | (indice & 3) << 6, n[2], n[3], n[4], n[5]]
}

/// Lo que se puede comprobar antes de dormir.
pub fn validar(que: &Despertar, propia: Mac) -> Result<(), Fallo> {
    if que.patrones.len() > PATRONES {
        return Err(Fallo::no_soportado("más de 18 patrones para despertar"));
    }
    for (desde, mascara, bytes) in &que.patrones {
        patron(*desde, mascara, bytes, propia)?;
    }
    if let Some(p) = &que.pareja {
        algoritmo(p.cifrado)?;
    }
    if let Some(g) = que.grupos.last() {
        algoritmo(g.cifrado)?;
    }
    if que.grupo.as_ref().is_some_and(|(kek, kck, _)| kek.len() > 32 || kck.len() > 32) {
        return Err(Fallo::no_soportado("claves del saludo de más de 32 bytes"));
    }
    Ok(())
}

/// Las claves como las quiere el firmware de vela.
struct Claves {
    pareja: u8,
    grupo: u8,
    /// Vectores y números de ambas, en la forma de la orden global.
    cuentas: [u8; 56],
}

fn claves(que: &Despertar) -> Result<Claves, Fallo> {
    let mut c = Claves { pareja: 0, grupo: 0, cuentas: [0; 56] };
    let Some(p) = &que.pareja else { return Ok(c) };
    c.pareja = algoritmo(p.cifrado)?;
    let mut poner = |en: usize, v: &[u8]| {
        if let Some(d) = c.cuentas.get_mut(en..en + v.len()) {
            d.copy_from_slice(v);
        }
    };
    poner(0, &vector(p.enviado.wrapping_add(1), p.indice));
    // Marca de validez y de comprobar los símbolos de las dos.
    poner(8, &[0xdd, 0x3]);
    poner(16, &vector(p.vistos[0], p.indice));
    if let Some(g) = que.grupos.last() {
        c.grupo = algoritmo(g.cifrado)?;
        poner(10, &[g.indice]);
        poner(24 + 8 * usize::from(g.indice & 3), &vector(g.vistos[0], g.indice));
    }
    Ok(c)
}

/// Los bytes que el firmware deja para la cabecera de cifrado en sus tramas.
fn hueco_de_cifrado(chip: Chip, pareja: u8) -> usize {
    if !chip.es_be() && chip != Chip::R8852c && matches!(pareja, 6 | 9) { 8 } else { 0 }
}

/// La cabecera 802.11 de una trama de datos cifrada hacia el punto, con el hueco
/// que el firmware rellena.
fn cabecera(propia: Mac, punto: Mac, cifrada: bool, hueco: usize) -> Vec<u8> {
    let mut t = alloc::vec![0x08u8, if cifrada { 0x41 } else { 0x01 }, 0, 0];
    t.extend_from_slice(&punto);
    t.extend_from_slice(&propia);
    t.extend_from_slice(&punto);
    t.extend_from_slice(&[0, 0]);
    t.resize(t.len() + hueco, 0);
    t
}

/// La respuesta a la renovación de la clave de grupo; el firmware la completa.
fn trama_de_saludo(propia: Mac, punto: Mac, hueco: usize, pareja: u8, akm: u32) -> Vec<u8> {
    let mut t = cabecera(propia, punto, true, hueco);
    t.extend_from_slice(&[0xaa, 0xaa, 0x03, 0, 0, 0, 0x88, 0x8e, 0x01, 0x03, 0x00, 0x5f, 0x02, 0x03]);
    let version = match akm & 0xff {
        _ if pareja == 3 => 1,
        1 | 2 => 2,
        3..=6 => 3,
        _ => 0,
    };
    t.push(version);
    t.resize(t.len() + 92, 0);
    t
}

/// La contestación ARP con la dirección propia.
fn trama_arp(propia: Mac, punto: Mac, hueco: usize, cifrada: bool, ip: [u8; 4]) -> Vec<u8> {
    let mut t = cabecera(propia, punto, cifrada, hueco);
    t.extend_from_slice(&[0xaa, 0xaa, 0x03, 0, 0, 0, 0x08, 0x06]);
    // Ethernet, IPv4, respuesta.
    t.extend_from_slice(&[0, 1, 0x08, 0x00, 6, 4, 0, 2]);
    for _ in 0..2 {
        t.extend_from_slice(&propia);
        t.extend_from_slice(&ip);
    }
    t
}

fn palabras(v: &[u32]) -> Vec<u8> {
    v.iter().flat_map(|p| p.to_le_bytes()).collect()
}

/// La fila de la memoria de patrones; sin patrón, la borra.
fn fila(fw: &mut Firmware<'_>, indice: usize, p: Option<&Patron>) -> Result<(), Fallo> {
    let w0 = 1 | (indice as u32) << 1;
    let mut w = [w0, 0, 0, 0, 0, 0];
    if let Some(p) = p {
        w[1..5].copy_from_slice(&p.mascara);
        w[5] = u32::from(p.suma)
            | 1 << 23
            | u32::from(p.uno) << 24
            | u32::from(p.grupo) << 25
            | u32::from(p.difusion) << 26
            | 1 << 31;
    }
    fw.mandar(CLASE, 0xc, true, &palabras(&w))
}

/// Con el firmware de vela ya en marcha y la conexión repetida: claves,
/// patrones, respuestas propias y las causas que despiertan. `claves_puestas`
/// son (entrada, índice) de cada hueco de la memoria de direcciones.
pub fn mandar(
    fw: &mut Firmware<'_>,
    que: &Despertar,
    propia: Mac,
    punto: Mac,
    claves_puestas: &[Option<(u8, u8)>; 7],
) -> Result<(), Fallo> {
    let chip = fw.par.chip;
    let macid = 0u32;
    let c = claves(que)?;
    let hueco = hueco_de_cifrado(chip, c.pareja);
    for (i, (desde, mascara, bytes)) in que.patrones.iter().enumerate() {
        let p = patron(*desde, mascara, bytes, propia)?;
        fila(fw, i, Some(&p)).con("cargar un patrón para despertar")?;
    }
    // La respuesta ARP, que sirve también para mantener viva la conexión.
    let ip = que.direccion.unwrap_or_default();
    fw.guardar_trama(TRAMA_ARP, &trama_arp(propia, punto, hueco, c.pareja != 0, ip))?;
    let arp = u32::from(TRAMA_ARP);
    fw.mandar(CLASE, 0x0, true, &palabras(&[1 | arp << 8 | 5 << 16 | macid << 24]))
        .con("mantener viva la conexión mientras vela")?;
    if que.desconexion {
        // Mirar cada 100 ms y darlo por perdido tras 5 intentos.
        fw.mandar(CLASE, 0x1, true, &palabras(&[1 | macid << 8 | 100 << 16 | 5 << 24, 0]))
            .con("vigilar la pérdida del punto")?;
    }
    if let Some((kek, kck, _)) = que.grupo.as_ref().filter(|_| c.grupo != 0) {
        fw.guardar_trama(TRAMA_SALUDO, &trama_de_saludo(propia, punto, hueco, c.pareja, que.akm))?;
        // Activa; la trama con que contesta y la autenticación; KCK, KEK y el
        // resto de claves (IGTK incluida) en cero.
        let mut carga = palabras(&[1 | macid << 16 | u32::from(TRAMA_SALUDO) << 24, (que.akm & 0xff) << 10]);
        let mut info = [0u8; 204];
        for (en, clave) in [(0, kck), (32, kek)] {
            if let Some(d) = info.get_mut(en..en + clave.len()) {
                d.copy_from_slice(clave);
            }
        }
        carga.extend_from_slice(&info);
        fw.mandar(CLASE, 0x3, true, &carga).con("pedirle que renueve la clave de grupo")?;
    }
    if que.direccion.is_some() {
        fw.mandar(CLASE, 0x4, true, &palabras(&[1 | macid << 16 | arp << 24, 0]))
            .con("pedirle que conteste ARP")?;
    }
    let activas = u32::from(!que.patrones.is_empty())
        | u32::from(que.magico) << 1
        | u32::from(que.desconexion) << 4
        | macid << 24;
    fw.mandar(CLASE, 0x8, true, &palabras(&[activas])).con("fijar las causas que despiertan")?;
    if chip == Chip::R8852c {
        seguridad_8852c(fw, que, claves_puestas)?;
    } else if chip.es_be() {
        seguridad_8922a(fw, que, claves_puestas)?;
    }
    let mut global = palabras(&[1 | macid << 8 | u32::from(c.pareja) << 16 | u32::from(c.grupo) << 24]);
    global.extend_from_slice(&c.cuentas);
    fw.mandar(CLASE, 0x2, true, &global).con("activar la vela")?;
    let estado = if chip.es_be() { 0x9cb8 } else { 0x9c50 };
    fw.r.esperar8("esperar a que el firmware quede velando", 50_000, estado, 1 << 1, 1 << 1)
}

/// El 8852C lleva además las claves en la tabla de datos del MACID.
fn seguridad_8852c(fw: &mut Firmware<'_>, que: &Despertar, puestas: &[Option<(u8, u8)>; 7]) -> Result<(), Fallo> {
    // MACID 0 en modo de escritura; ocho palabras y sus ocho máscaras.
    let (mut w, mut m) = ([0u32; 8], [0u32; 8]);
    let (mut validas, mut w4, mut w5, mut w6) = (0u32, 0u32, 0u32, 0u32);
    for (i, p) in puestas.iter().enumerate() {
        let Some((entrada, indice)) = *p else { continue };
        validas |= 1 << i;
        w4 |= u32::from(indice & 3) << (18 + 2 * i);
        if i < 3 {
            w5 |= u32::from(entrada) << (8 + 8 * i);
        } else {
            w6 |= u32::from(entrada) << (8 * (i - 3));
        }
    }
    w[4] = w4;
    m[4] = 0xfffc_0000;
    w[5] = w5 | validas;
    m[5] = u32::MAX;
    w[6] = w6;
    m[6] = u32::MAX;
    if let Some(p) = &que.pareja {
        let v = vector(p.enviado.wrapping_add(1), p.indice);
        w[0] = u32::from(u16::from_le_bytes([v[0], v[1]])) << 16;
        m[0] = 0xffff_0000;
        w[1] = u32::from_le_bytes([v[4], v[5], v[6], v[7]]);
        m[1] = u32::MAX;
        w[4] |= u32::from(p.indice & 3) << 9;
        m[4] |= 0x3 << 9;
    }
    let mut carga = palabras(&[1 << 7]);
    carga.extend_from_slice(&palabras(&w));
    carga.extend_from_slice(&palabras(&m));
    fw.mandar(0x5, 0x9, false, &carga).con("dar las claves a la tabla de datos")
}

/// La misma tabla en el 8922A: dieciséis palabras y sus dieciséis máscaras.
fn seguridad_8922a(fw: &mut Firmware<'_>, que: &Despertar, puestas: &[Option<(u8, u8)>; 7]) -> Result<(), Fallo> {
    let (mut w, mut m) = ([0u32; 16], [0u32; 16]);
    let mut validas = 0u32;
    let mut entradas = [0u32; 7];
    for (i, (p, e)) in puestas.iter().zip(entradas.iter_mut()).enumerate() {
        let Some((entrada, indice)) = *p else { continue };
        validas |= 1 << i;
        w[4] |= u32::from(indice & 3) << (18 + 2 * i);
        *e = u32::from(entrada);
    }
    let [e0, e1, e2, e3, e4, e5, e6] = entradas;
    // Sin varios enlaces: solo se dice que no es de un MLD.
    m[2] = 1 << 31;
    m[4] = 0xfffc_0000;
    w[5] = validas << 8 | e0 << 24;
    m[5] = 0xffff_ff00;
    w[6] = e1 | e2 << 8 | e3 << 16 | e4 << 24;
    m[6] = u32::MAX;
    w[7] = e5 | e6 << 8;
    m[7] = 0xffff;
    if let Some(p) = &que.pareja {
        let v = vector(p.enviado.wrapping_add(1), p.indice);
        w[0] = u32::from(u16::from_le_bytes([v[0], v[1]])) << 16;
        m[0] = 0xffff_0000;
        w[1] = u32::from_le_bytes([v[4], v[5], v[6], v[7]]);
        m[1] = u32::MAX;
        w[4] |= u32::from(p.indice & 3) << 9;
        m[4] |= 0x3 << 9;
    }
    let mut carga = palabras(&[1 << 7]);
    carga.extend_from_slice(&palabras(&w));
    carga.extend_from_slice(&palabras(&m));
    fw.mandar(0x5, 0xc, false, &carga).con("dar las claves a la tabla de datos")
}

/// Antes de cambiar de firmware: nada de lo que llegue va al equipo.
pub fn cerrar_recepcion(r: &mut Regs<Bus>, chip: Chip) -> Result<(), Fallo> {
    for d in filtros(chip) {
        r.e32(d, 0);
    }
    r.quitar32(informes_de_recepcion(chip), 1);
    r.comprobar("cerrar la recepción antes de dormir")
}

/// Los registros que dicen a quién van la gestión, el control y los datos.
fn filtros(chip: Chip) -> [u32; 3] {
    if chip.es_be() { [0x1_1428, 0x1_1424, 0x1_142c] } else { [0xce28, 0xce24, 0xce2c] }
}

fn informes_de_recepcion(chip: Chip) -> u32 {
    if chip.es_be() { 0x1_1440 } else { 0xce40 }
}

/// El firmware de vela descifra también la gestión protegida.
pub fn descifrar_gestion(r: &mut Regs<Bus>, chip: Chip) {
    let bits = if chip == Chip::R8852c { 1 << 5 } else { 1 << 5 | 1 << 4 };
    r.poner32(0x9d00, bits);
}

/// Las cuotas de entrada de la memoria de paquetes en vela (índices 6 y 7:
/// mínima y máxima del motor de recepción).
fn cuotas(r: &mut Regs<Bus>, chip: Chip) -> Result<(), Fallo> {
    let (min, max): (u32, u32) = match chip {
        Chip::R8852a => (356, 1005),
        Chip::R8852b | Chip::R8851b => (89, 133),
        Chip::R8852bt => (178, 1929),
        _ => return Ok(()),
    };
    r.e32(0x9040 + 4 * 6, min | max << 16);
    r.e32(0x9040 + 4 * 7, 0);
    r.comprobar("repartir la memoria de paquetes para velar")
}

/// Si el firmware sabe recibir la orden de guardar la recepción en su
/// procesador.
pub fn guarda_recepcion(chip: Chip, version: u32) -> bool {
    let desde = match chip {
        Chip::R8851b => 0x001d_3900,
        Chip::R8852a => 0x000d_2500,
        Chip::R8852b => 0x001d_1e00,
        _ => 0,
    };
    version >= desde
}

/// Deja el MAC recibiendo solo para el firmware. La orden al procesador sobre la
/// recepción va aparte, por registros.
pub fn preparar_mac(r: &mut Regs<Bus>, chip: Chip, guarda: bool) -> Result<(), Fallo> {
    r.quitar32(if chip.es_be() { 0x1_1420 } else { 0xce20 }, 1);
    r.quitar32(informes_de_recepcion(chip), 1);
    let reenvios: &[u32] = if chip.es_be() {
        &[0x9c10, 0x9c14, 0x9c18, 0x9c1c, 0x9c20, 0x9c24, 0x9c30]
    } else {
        &[0x9c04, 0x9c08, 0x9c14, 0x9c18]
    };
    for &d in reenvios {
        r.e32(d, 0);
    }
    if guarda {
        if chip == Chip::R8852c {
            r.poner32(0x0504, 1 << 8);
        } else {
            r.e8(0x815e, 0);
        }
    }
    r.comprobar("preparar el MAC para velar")
}

/// Antes de `preparar_mac`: cuotas y parada de la entrega al equipo.
pub fn parar_entrega(r: &mut Regs<Bus>, chip: Chip) -> Result<(), Fallo> {
    if chip.es_be() {
        r.poner32(0x8914, 1 << 16);
    } else {
        cuotas(r, chip)?;
        r.poner32(0x8920, 1);
    }
    r.comprobar("parar la entrega al equipo")
}

/// El firmware despierta el MAC al volver a recibir todo.
pub fn abrir_recepcion(r: &mut Regs<Bus>, chip: Chip) -> Result<(), Fallo> {
    for d in filtros(chip) {
        r.e32(d, if chip.es_be() { 0xffff } else { 0x5555_5555 });
    }
    r.comprobar("abrir la recepción en vela")
}

/// Lo que hace que el chip conserve lo suyo aunque PCIe lo reinicie al dormir
/// (`si`), o que vuelva a lo normal.
pub fn conservar(r: &mut Regs<Bus>, chip: Chip, si: bool) -> Result<(), Fallo> {
    r.poner32(0x001c, 1 << 5);
    if si {
        r.poner32(0x001c, 1 << 6);
    } else {
        r.quitar32(0x001c, 1 << 6);
    }
    r.quitar32(0x001c, 1 << 5);
    if chip.es_be() {
        // Reloj congelado mientras dure el reinicio de PCIe, y el plazo de los
        // errores del enlace alargado.
        if si {
            r.poner32(0x3004, 1 << 26);
        } else {
            r.quitar32(0x3004, 1 << 26);
        }
        let v = r.l32(0x34a8);
        if v & (1 << 31) != 0 {
            if si {
                r.e32(0x34a8, v & !(0x7 << 17) | 0x7 << 17);
                r.quitar32(0x34b0, 1 << 2);
            } else {
                r.poner32(0x34b0, 1 << 2 | 1 << 5);
                r.e32(0x34a8, v & !(0x7 << 17) | 0x2 << 17);
            }
        }
    } else if chip != Chip::R8852c {
        if si {
            r.quitar32(0x0070, 1 << 15);
            r.poner32(0x1000, 1 << 21 | 1 << 19);
        } else {
            r.poner32(0x0070, 1 << 15);
            r.quitar32(0x1000, 1 << 21 | 1 << 19);
        }
    } else if si {
        r.quitar32(0x3008, 1 << 7 | 1 << 6);
    } else {
        r.poner32(0x3008, 1 << 7 | 1 << 6);
    }
    r.comprobar("preparar el enlace para dormir")
}

/// Por qué despertó, leído antes de volver a arrancar el chip.
pub fn causa(r: &mut Regs<Bus>, chip: Chip, version: u32) -> Result<&'static str, Fallo> {
    let registro = match chip {
        Chip::R8922a if version >= 0x0023_1600 => 0x0504,
        Chip::R8922a => 0x715f,
        Chip::R8852c if version >= 0x001b_5000 => 0x0504,
        Chip::R8852c => 0x715f,
        _ => 0x815f,
    };
    let v = r.l8(registro);
    r.comprobar("leer la causa de despertar")?;
    Ok(match v {
        0x01 => "renovación de la clave de pareja",
        0x02 => "renovación de la clave de grupo",
        0x04 => "el punto desasoció",
        0x08 => "el punto desautenticó",
        0x10 => "se perdió el punto de acceso",
        0x21 => "paquete mágico",
        0x23 => "una trama coincidió con un patrón",
        0 => "ninguna causa del wifi",
        _ => return Err(Fallo::nuevo(Causa::Protocolo, format!("causa de despertar desconocida: {:#x}", v))),
    })
}
