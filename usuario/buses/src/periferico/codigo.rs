//! Cómo cruzan el canal los tipos de la familia `periferico`. Lo usan el lado
//! del servicio (`atender`) y el del programa (`remoto`).

use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::periferico::{
    EstadoParalelo, EstadoRanura, ErroresSerie, Etiqueta, Flujo, InfoFido, InfoLector, InfoNfc, InfoParalelo, InfoSerie, LineasSerie,
    ModoBits, ModoParalelo, ModoSerial, Paradas, Paridad, PedidoPin, Propiedad, ProtocoloTarjeta, Rs485, TipoEtiqueta, ValorSuelto,
};
use controlador::remoto::{Escritor, Lector};

// Operaciones comunes: lo que no cabe en una respuesta se recoge aparte.
pub(super) const RECOGER: u32 = 16;

pub(super) mod serie {
    pub const INFO: u32 = 20;
    pub const MODO: u32 = 21;
    pub const FIJAR_MODO: u32 = 22;
    pub const ESCRIBIR: u32 = 23;
    pub const LEER: u32 = 24;
    pub const DRENAR: u32 = 25;
    pub const VACIAR: u32 = 26;
    pub const DTR_RTS: u32 = 27;
    pub const LINEAS: u32 = 28;
    pub const CORTE: u32 = 29;
    pub const ERRORES: u32 = 30;
    pub const RS485: u32 = 31;
    pub const LATENCIA: u32 = 32;
    pub const MODO_BITS: u32 = 33;
    pub const LEER_PINES: u32 = 34;
    pub const ESCRIBIR_PINES: u32 = 35;
    pub const EEPROM_LEER: u32 = 36;
    pub const EEPROM_ESCRIBIR: u32 = 37;
}

pub(super) mod paralelo {
    pub const INFO: u32 = 40;
    pub const ESTADO: u32 = 41;
    pub const MODO: u32 = 42;
    pub const FIJAR_MODO: u32 = 43;
    pub const IDENTIFICACION: u32 = 44;
    pub const ESCRIBIR: u32 = 45;
    pub const LEER: u32 = 46;
    pub const DIRECCION: u32 = 47;
    pub const REINICIAR: u32 = 48;
}

pub(super) mod tarjetas {
    pub const INFO: u32 = 50;
    pub const ESTADO: u32 = 51;
    pub const ENCENDER: u32 = 52;
    pub const APAGAR: u32 = 53;
    pub const PROTOCOLO: u32 = 54;
    pub const TRANSMITIR: u32 = 55;
    pub const ESPERAR: u32 = 56;
    pub const VERIFICAR_PIN: u32 = 57;
    pub const MODIFICAR_PIN: u32 = 58;
    pub const PROPIA: u32 = 59;
}

pub(super) mod nfc {
    pub const INFO: u32 = 60;
    pub const BUSCAR: u32 = 61;
    pub const INTERCAMBIAR: u32 = 62;
    pub const SOLTAR: u32 = 63;
    pub const EMULAR: u32 = 64;
}

pub(super) mod fido {
    pub const INFO: u32 = 70;
    pub const INTERCAMBIAR: u32 = 71;
    pub const CANCELAR: u32 = 72;
    pub const AVISAR: u32 = 73;
}

pub(super) mod otro {
    pub const NOMBRE: u32 = 80;
    pub const PROPIEDADES: u32 = 81;
    pub const LEER: u32 = 82;
    pub const ESCRIBIR: u32 = 83;
}

fn malo(que: &str) -> Fallo {
    Fallo::protocolo(alloc::format!("el otro lado mandó {} que no existe", que))
}

/// Un valor de una enumeración, por su posición en `todos`.
fn poner<T: PartialEq + Copy>(e: &mut Escritor, todos: &[T], v: T) {
    e.u8(todos.iter().position(|t| *t == v).unwrap_or(0) as u8);
}

fn sacar<T: Copy>(l: &mut Lector<'_>, todos: &[T], que: &str) -> Result<T, Fallo> {
    let n = usize::from(l.u8()?);
    todos.get(n).copied().ok_or_else(|| malo(que))
}

const PARIDADES: [Paridad; 5] = [Paridad::Ninguna, Paridad::Impar, Paridad::Par, Paridad::Marca, Paridad::Espacio];
const PARADAS: [Paradas; 3] = [Paradas::Una, Paradas::UnaYMedia, Paradas::Dos];
const FLUJOS: [Flujo; 4] = [Flujo::Ninguno, Flujo::RtsCts, Flujo::DtrDsr, Flujo::XonXoff];
const MODOS_BITS: [ModoBits; 8] = [
    ModoBits::Serie,
    ModoBits::Bits,
    ModoBits::BitsSincrono,
    ModoBits::Mpsse,
    ModoBits::Mcu,
    ModoBits::Opto,
    ModoBits::Cbus,
    ModoBits::Fifo,
];
const MODOS_PARALELO: [ModoParalelo; 5] =
    [ModoParalelo::Compatible, ModoParalelo::Nibble, ModoParalelo::Byte, ModoParalelo::Epp, ModoParalelo::Ecp];
const RANURAS: [EstadoRanura; 3] = [EstadoRanura::Vacia, EstadoRanura::Presente, EstadoRanura::Activa];
const PROTOCOLOS: [ProtocoloTarjeta; 2] = [ProtocoloTarjeta::T0, ProtocoloTarjeta::T1];
const TIPOS: [TipoEtiqueta; 7] = [
    TipoEtiqueta::Tipo1,
    TipoEtiqueta::Tipo2,
    TipoEtiqueta::Tipo3,
    TipoEtiqueta::Tipo4A,
    TipoEtiqueta::Tipo4B,
    TipoEtiqueta::Tipo5,
    TipoEtiqueta::Otra,
];

pub(super) fn poner_modo(e: &mut Escritor, m: &ModoSerial) {
    e.u32(m.baudios).u8(m.bits);
    poner(e, &PARIDADES, m.paridad);
    poner(e, &PARADAS, m.paradas);
    poner(e, &FLUJOS, m.flujo);
}

pub(super) fn leer_modo(l: &mut Lector<'_>) -> Result<ModoSerial, Fallo> {
    Ok(ModoSerial {
        baudios: l.u32()?,
        bits: l.u8()?,
        paridad: sacar(l, &PARIDADES, "una paridad")?,
        paradas: sacar(l, &PARADAS, "unos bits de parada")?,
        flujo: sacar(l, &FLUJOS, "un control de flujo")?,
    })
}

pub(super) fn poner_info_serie(e: &mut Escritor, i: &InfoSerie) {
    e.texto(&i.chip).u32(i.baudios_minimos).u32(i.baudios_maximos).logico(i.rs485).logico(i.modos_bits).logico(i.eeprom).u8(i.pines);
}

pub(super) fn leer_info_serie(l: &mut Lector<'_>) -> Result<InfoSerie, Fallo> {
    Ok(InfoSerie {
        chip: l.texto()?,
        baudios_minimos: l.u32()?,
        baudios_maximos: l.u32()?,
        rs485: l.logico()?,
        modos_bits: l.logico()?,
        eeprom: l.logico()?,
        pines: l.u8()?,
    })
}

pub(super) fn poner_lineas(e: &mut Escritor, v: &LineasSerie) {
    e.logico(v.cts).logico(v.dsr).logico(v.ri).logico(v.cd);
}

pub(super) fn leer_lineas(l: &mut Lector<'_>) -> Result<LineasSerie, Fallo> {
    Ok(LineasSerie { cts: l.logico()?, dsr: l.logico()?, ri: l.logico()?, cd: l.logico()? })
}

pub(super) fn poner_errores(e: &mut Escritor, v: &ErroresSerie) {
    e.u64(v.trama).u64(v.paridad).u64(v.desborde).u64(v.cortes);
}

pub(super) fn leer_errores(l: &mut Lector<'_>) -> Result<ErroresSerie, Fallo> {
    Ok(ErroresSerie { trama: l.u64()?, paridad: l.u64()?, desborde: l.u64()?, cortes: l.u64()? })
}

pub(super) fn poner_rs485(e: &mut Escritor, v: Option<Rs485>) {
    e.logico(v.is_some());
    let v = v.unwrap_or_default();
    e.logico(v.rts_al_enviar).logico(v.recibir_al_enviar).u16(v.antes_ms).u16(v.despues_ms);
}

pub(super) fn leer_rs485(l: &mut Lector<'_>) -> Result<Option<Rs485>, Fallo> {
    let hay = l.logico()?;
    let v = Rs485 { rts_al_enviar: l.logico()?, recibir_al_enviar: l.logico()?, antes_ms: l.u16()?, despues_ms: l.u16()? };
    Ok(hay.then_some(v))
}

pub(super) fn poner_modo_bits(e: &mut Escritor, m: ModoBits) {
    poner(e, &MODOS_BITS, m);
}

pub(super) fn leer_modo_bits(l: &mut Lector<'_>) -> Result<ModoBits, Fallo> {
    sacar(l, &MODOS_BITS, "un modo de bits")
}

pub(super) fn poner_modo_paralelo(e: &mut Escritor, m: ModoParalelo) {
    poner(e, &MODOS_PARALELO, m);
}

pub(super) fn leer_modo_paralelo(l: &mut Lector<'_>) -> Result<ModoParalelo, Fallo> {
    sacar(l, &MODOS_PARALELO, "un modo paralelo")
}

pub(super) fn poner_estado_paralelo(e: &mut Escritor, v: &EstadoParalelo) {
    e.logico(v.ocupado).logico(v.ack).logico(v.sin_papel).logico(v.seleccionado).logico(v.error).u8(v.crudo);
}

pub(super) fn leer_estado_paralelo(l: &mut Lector<'_>) -> Result<EstadoParalelo, Fallo> {
    Ok(EstadoParalelo {
        ocupado: l.logico()?,
        ack: l.logico()?,
        sin_papel: l.logico()?,
        seleccionado: l.logico()?,
        error: l.logico()?,
        crudo: l.u8()?,
    })
}

pub(super) fn poner_info_paralelo(e: &mut Escritor, i: &InfoParalelo) {
    e.texto(&i.chip).u16(i.fifo).u8(i.modos.len().min(16) as u8);
    for m in i.modos.iter().take(16) {
        poner_modo_paralelo(e, *m);
    }
}

pub(super) fn leer_info_paralelo(l: &mut Lector<'_>) -> Result<InfoParalelo, Fallo> {
    let (chip, fifo, n) = (l.texto()?, l.u16()?, l.u8()?);
    let mut modos = Vec::new();
    for _ in 0..n {
        modos.push(leer_modo_paralelo(l)?);
    }
    Ok(InfoParalelo { chip, modos, fifo })
}

pub(super) fn poner_ranura(e: &mut Escritor, v: EstadoRanura) {
    poner(e, &RANURAS, v);
}

pub(super) fn leer_ranura(l: &mut Lector<'_>) -> Result<EstadoRanura, Fallo> {
    sacar(l, &RANURAS, "un estado de ranura")
}

pub(super) fn poner_protocolo(e: &mut Escritor, v: ProtocoloTarjeta) {
    poner(e, &PROTOCOLOS, v);
}

pub(super) fn leer_protocolo(l: &mut Lector<'_>) -> Result<ProtocoloTarjeta, Fallo> {
    sacar(l, &PROTOCOLOS, "un protocolo de tarjeta")
}

pub(super) fn poner_info_lector(e: &mut Escritor, i: &InfoLector) {
    e.texto(&i.nombre).u8(i.ranuras).logico(i.pin_verificar).logico(i.pin_modificar).logico(i.apdu_extendida);
}

pub(super) fn leer_info_lector(l: &mut Lector<'_>) -> Result<InfoLector, Fallo> {
    Ok(InfoLector {
        nombre: l.texto()?,
        ranuras: l.u8()?,
        pin_verificar: l.logico()?,
        pin_modificar: l.logico()?,
        apdu_extendida: l.logico()?,
    })
}

pub(super) fn poner_pin(e: &mut Escritor, p: &PedidoPin) {
    e.bytes(&p.plantilla).u8(p.minimo).u8(p.maximo).u8(p.posicion).logico(p.bcd).u8(p.posicion_nuevo).u8(p.segundos);
}

pub(super) fn leer_pin(l: &mut Lector<'_>) -> Result<PedidoPin, Fallo> {
    Ok(PedidoPin {
        plantilla: l.bytes()?.to_vec(),
        minimo: l.u8()?,
        maximo: l.u8()?,
        posicion: l.u8()?,
        bcd: l.logico()?,
        posicion_nuevo: l.u8()?,
        segundos: l.u8()?,
    })
}

pub(super) fn poner_info_nfc(e: &mut Escritor, i: &InfoNfc) {
    e.texto(&i.chip).logico(i.emula).u8(i.tipos.len().min(16) as u8);
    for t in i.tipos.iter().take(16) {
        poner(e, &TIPOS, *t);
    }
}

pub(super) fn leer_info_nfc(l: &mut Lector<'_>) -> Result<InfoNfc, Fallo> {
    let (chip, emula, n) = (l.texto()?, l.logico()?, l.u8()?);
    let mut tipos = Vec::new();
    for _ in 0..n {
        tipos.push(sacar(l, &TIPOS, "un tipo de etiqueta")?);
    }
    Ok(InfoNfc { chip, tipos, emula })
}

pub(super) fn poner_etiqueta(e: &mut Escritor, t: Option<&Etiqueta>) {
    e.logico(t.is_some());
    if let Some(t) = t {
        poner(e, &TIPOS, t.tipo);
        e.bytes(&t.uid).bytes(&t.atq).bytes(&t.sak).bytes(&t.ats);
    }
}

pub(super) fn leer_etiqueta(l: &mut Lector<'_>) -> Result<Option<Etiqueta>, Fallo> {
    if !l.logico()? {
        return Ok(None);
    }
    Ok(Some(Etiqueta {
        tipo: sacar(l, &TIPOS, "un tipo de etiqueta")?,
        uid: l.bytes()?.to_vec(),
        atq: l.bytes()?.to_vec(),
        sak: l.bytes()?.to_vec(),
        ats: l.bytes()?.to_vec(),
    }))
}

pub(super) fn poner_info_fido(e: &mut Escritor, i: &InfoFido) {
    e.texto(&i.nombre).u8(i.protocolo).u8(i.version.0).u8(i.version.1).u8(i.version.2);
    e.logico(i.cbor).logico(i.msg).logico(i.wink).u16(i.mensaje_maximo);
}

pub(super) fn leer_info_fido(l: &mut Lector<'_>) -> Result<InfoFido, Fallo> {
    Ok(InfoFido {
        nombre: l.texto()?,
        protocolo: l.u8()?,
        version: (l.u8()?, l.u8()?, l.u8()?),
        cbor: l.logico()?,
        msg: l.logico()?,
        wink: l.logico()?,
        mensaje_maximo: l.u16()?,
    })
}

pub(super) fn poner_valor(e: &mut Escritor, v: &ValorSuelto) {
    match v {
        ValorSuelto::Logico(b) => {
            e.u8(0).logico(*b);
        }
        ValorSuelto::Numero(n) => {
            e.u8(1).u64(*n as u64);
        }
        ValorSuelto::Texto(t) => {
            e.u8(2).texto(t);
        }
        ValorSuelto::Bytes(b) => {
            e.u8(3).bytes(b);
        }
    }
}

pub(super) fn leer_valor(l: &mut Lector<'_>) -> Result<ValorSuelto, Fallo> {
    Ok(match l.u8()? {
        0 => ValorSuelto::Logico(l.logico()?),
        1 => ValorSuelto::Numero(l.u64()? as i64),
        2 => ValorSuelto::Texto(l.texto()?),
        3 => ValorSuelto::Bytes(l.bytes()?.to_vec()),
        _ => return Err(malo("un valor")),
    })
}

/// Cuántas propiedades caben en una respuesta.
const MAX_PROPIEDADES: usize = 256;

pub(super) fn poner_propiedades(e: &mut Escritor, p: &[Propiedad]) {
    e.u32(p.len().min(MAX_PROPIEDADES) as u32);
    for p in p.iter().take(MAX_PROPIEDADES) {
        e.texto(&p.nombre).texto(&p.unidad).logico(p.escribible).u64(p.minimo as u64).u64(p.maximo as u64);
    }
}

pub(super) fn leer_propiedades(l: &mut Lector<'_>) -> Result<Vec<Propiedad>, Fallo> {
    let n = l.u32()?;
    let mut v = Vec::new();
    for _ in 0..n {
        v.push(Propiedad { nombre: l.texto()?, unidad: l.texto()?, escribible: l.logico()?, minimo: l.u64()? as i64, maximo: l.u64()? as i64 });
    }
    Ok(v)
}
