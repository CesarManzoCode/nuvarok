//! XZ en flujo (formato .xz 1.2): LZMA2 con los filtros delta y BCJ x86,
//! varios flujos seguidos y todas sus sumas (CRC32, CRC64, SHA-256, el índice
//! y el pie).

mod lzma;

use alloc::vec;
use alloc::vec::Vec;

use compresion::sumas::{crc32, crc64};
use cripto::Hash;
use cripto::hash::Resumidor;

use self::lzma::Lzma2;
use crate::fuente::Fuente;
use crate::{Error, Leer};

/// El diccionario que se admite si no se dice otro.
pub const DICCIONARIO_POR_DEFECTO: u64 = 256 << 20;

const FIRMA: [u8; 6] = [0xfd, b'7', b'z', b'X', b'Z', 0];

enum Suma {
    Ninguna,
    Crc32(u32),
    Crc64(u64),
    Sha256(Resumidor),
}

impl Suma {
    fn nueva(tipo: u8) -> Result<Suma, Error> {
        match tipo {
            0 => Ok(Suma::Ninguna),
            1 => Ok(Suma::Crc32(0)),
            4 => Ok(Suma::Crc64(0)),
            10 => Ok(Suma::Sha256(Hash::Sha256.resumidor())),
            _ => Err(Error::Datos("xz: tipo de suma que no se sabe comprobar")),
        }
    }

    fn agregar(&mut self, datos: &[u8]) {
        match self {
            Suma::Ninguna => {}
            Suma::Crc32(c) => *c = crc32(*c, datos),
            Suma::Crc64(c) => *c = crc64(*c, datos),
            Suma::Sha256(r) => r.agregar(datos),
        }
    }

    fn terminar(self) -> Vec<u8> {
        match self {
            Suma::Ninguna => Vec::new(),
            Suma::Crc32(c) => c.to_le_bytes().to_vec(),
            Suma::Crc64(c) => c.to_le_bytes().to_vec(),
            Suma::Sha256(r) => r.terminar(),
        }
    }
}

enum Filtro {
    Delta { distancia: usize, historia: [u8; 256], pos: u8 },
    X86(X86),
}

struct X86 {
    pos: u32,
    mascara: u32,
    anterior: u32,
    /// El final del tramo anterior, que aún no se pudo decidir.
    pendiente: Vec<u8>,
}

impl X86 {
    /// Vuelve a relativas las direcciones de `call` y `jmp` de `b`; devuelve
    /// cuántos bytes del comienzo quedaron decididos.
    fn convertir(&mut self, b: &mut [u8]) -> usize {
        fn extremo(b: u8) -> bool {
            b == 0 || b == 0xff
        }
        // Por cada máscara admitida, qué byte del destino hay que revisar.
        const BIT: [u32; 5] = [0, 1, 2, 2, 3];
        if b.len() < 5 {
            return 0;
        }
        if self.pos.wrapping_sub(self.anterior) > 5 {
            self.anterior = self.pos.wrapping_sub(5);
        }
        let limite = b.len() - 5;
        let mut i = 0;
        while i <= limite {
            if b[i] != 0xe8 && b[i] != 0xe9 {
                i += 1;
                continue;
            }
            let aqui = self.pos.wrapping_add(i as u32);
            let salto = aqui.wrapping_sub(self.anterior);
            self.anterior = aqui;
            if salto > 5 {
                self.mascara = 0;
            } else {
                for _ in 0..salto {
                    self.mascara = (self.mascara & 0x77) << 1;
                }
            }
            let alto = b[i + 4];
            let m = self.mascara >> 1;
            if extremo(alto) && m <= 4 && m != 3 {
                let mut origen = u32::from_le_bytes([b[i + 1], b[i + 2], b[i + 3], alto]);
                let destino = loop {
                    let d = origen.wrapping_sub(aqui.wrapping_add(5));
                    if self.mascara == 0 {
                        break d;
                    }
                    let n = BIT.get((self.mascara >> 1) as usize).map_or(0, |&b| b * 8);
                    if !extremo((d >> (24 - n)) as u8) {
                        break d;
                    }
                    origen = d ^ ((1u64 << (32 - n)) - 1) as u32;
                };
                let d = destino.to_le_bytes();
                b[i + 1..i + 4].copy_from_slice(&d[..3]);
                b[i + 4] = if d[3] & 1 == 1 { 0xff } else { 0 };
                i += 5;
                self.mascara = 0;
            } else {
                i += 1;
                self.mascara |= 1;
                if extremo(alto) {
                    self.mascara |= 0x10;
                }
            }
        }
        self.pos = self.pos.wrapping_add(i as u32);
        i
    }
}

impl Filtro {
    /// Deshace el filtro sobre `datos`; con `ultimo`, no se guarda nada.
    fn aplicar(&mut self, datos: &mut Vec<u8>, ultimo: bool) {
        match self {
            Filtro::Delta { distancia, historia, pos } => {
                for b in datos.iter_mut() {
                    *b = b.wrapping_add(historia[usize::from(pos.wrapping_add(*distancia as u8))]);
                    historia[usize::from(*pos)] = *b;
                    *pos = pos.wrapping_sub(1);
                }
            }
            Filtro::X86(x) => {
                if !x.pendiente.is_empty() {
                    let mut todo = core::mem::take(&mut x.pendiente);
                    todo.append(datos);
                    *datos = todo;
                }
                let n = x.convertir(datos);
                if !ultimo {
                    x.pendiente.extend_from_slice(&datos[n..]);
                    datos.truncate(n);
                }
            }
        }
    }
}

struct Bloque {
    lzma: Lzma2,
    /// En el orden en que se aplicaron al comprimir.
    filtros: Vec<Filtro>,
    suma: Suma,
    cabecera: u64,
    declarado_comprimido: Option<u64>,
    declarado: Option<u64>,
    comprimido: u64,
    producido: u64,
}

/// Lo que va de un flujo .xz.
struct Flujo {
    tipo_suma: u8,
    bloques: u64,
    /// Resumen de los (tamaño, tamaño sin comprimir) de los bloques leídos,
    /// para comparar con el índice sin guardarlos.
    registros: Resumidor,
}

pub struct Xz<L: Leer> {
    fuente: Fuente<L>,
    tope: u64,
    flujo: Option<Flujo>,
    bloque: Option<Bloque>,
    salida: Vec<u8>,
    entregado: usize,
    hubo_flujo: bool,
    fin: bool,
}

/// Un número de hasta 63 bits en grupos de 7.
fn numero(mut byte: impl FnMut() -> Result<u8, Error>) -> Result<u64, Error> {
    let mut n = 0u64;
    for i in 0..9 {
        let b = byte()?;
        n |= u64::from(b & 0x7f) << (7 * i);
        if b & 0x80 == 0 {
            if b == 0 && i > 0 {
                break;
            }
            return Ok(n);
        }
    }
    Err(Error::Datos("xz: número mal codificado"))
}

impl<L: Leer> Xz<L> {
    pub fn nuevo(origen: L) -> Xz<L> {
        Xz::con_diccionario_maximo(origen, DICCIONARIO_POR_DEFECTO)
    }

    /// Admite diccionarios de hasta `tope` bytes; la memoria se pide según se
    /// va produciendo.
    pub fn con_diccionario_maximo(origen: L, tope: u64) -> Xz<L> {
        Xz {
            fuente: Fuente::nueva(origen),
            tope,
            flujo: None,
            bloque: None,
            salida: Vec::new(),
            entregado: 0,
            hubo_flujo: false,
            fin: false,
        }
    }

    fn empezar_flujo(&mut self) -> Result<(), Error> {
        if self.hubo_flujo {
            // El relleno entre flujos va de cuatro en cuatro ceros.
            let mut ceros = 0u64;
            while self.fuente.mirar()? == Some(0) {
                self.fuente.byte()?;
                ceros += 1;
            }
            if ceros % 4 != 0 {
                return Err(Error::Datos("xz: relleno entre flujos mal medido"));
            }
            if self.fuente.terminada()? {
                self.fin = true;
                return Ok(());
            }
        }
        let c: [u8; 12] = self.fuente.tomar()?;
        if c[..6] != FIRMA || c[6] != 0 || c[7] & 0xf0 != 0 || crc32(0, &c[6..8]).to_le_bytes() != c[8..] {
            return Err(Error::Datos("xz: cabecera de flujo inválida"));
        }
        Suma::nueva(c[7])?;
        self.flujo = Some(Flujo { tipo_suma: c[7], bloques: 0, registros: Hash::Sha256.resumidor() });
        self.hubo_flujo = true;
        Ok(())
    }

    fn empezar_bloque(&mut self) -> Result<(), Error> {
        let primero = self.fuente.byte_obligado()?;
        if primero == 0 {
            return self.indice_y_pie();
        }
        let largo = (usize::from(primero) + 1) * 4;
        let mut c = vec![0u8; largo];
        c[0] = primero;
        self.fuente.leer_exacto(&mut c[1..])?;
        let (cuerpo, suma) = c.split_at(largo - 4);
        if crc32(0, cuerpo).to_le_bytes() != *suma {
            return Err(Error::Datos("xz: la suma de la cabecera del bloque no coincide"));
        }
        let banderas = cuerpo[1];
        if banderas & 0x3c != 0 {
            return Err(Error::Datos("xz: bloque con opciones reservadas"));
        }
        let mut p = 2;
        let mut byte = || {
            let b = cuerpo.get(p).copied().ok_or(Error::Datos("xz: cabecera de bloque cortada"));
            p += 1;
            b
        };
        let declarado_comprimido = (banderas & 0x40 != 0).then(|| numero(&mut byte)).transpose()?;
        let declarado = (banderas & 0x80 != 0).then(|| numero(&mut byte)).transpose()?;
        let cuantos = usize::from(banderas & 3) + 1;
        let mut filtros = Vec::new();
        let mut lzma = None;
        for i in 0..cuantos {
            let id = numero(&mut byte)?;
            let n = numero(&mut byte)?;
            if n > 4 {
                return Err(Error::Datos("xz: filtro que no se admite"));
            }
            let mut prop = [0u8; 4];
            for b in prop.iter_mut().take(n as usize) {
                *b = byte()?;
            }
            let ultimo = i + 1 == cuantos;
            match (id, n) {
                (0x21, 1) if ultimo => lzma = Some(Lzma2::nuevo(prop[0], self.tope)?),
                (0x03, 1) if !ultimo => {
                    filtros.push(Filtro::Delta { distancia: usize::from(prop[0]) + 1, historia: [0; 256], pos: 0 });
                }
                (0x04, 0 | 4) if !ultimo => {
                    filtros.push(Filtro::X86(X86 {
                        pos: u32::from_le_bytes(prop),
                        mascara: 0,
                        anterior: u32::from_le_bytes(prop).wrapping_sub(5),
                        pendiente: Vec::new(),
                    }));
                }
                _ => return Err(Error::Datos("xz: filtro que no se admite")),
            }
        }
        if cuerpo.get(p..).is_none_or(|r| r.iter().any(|&b| b != 0)) {
            return Err(Error::Datos("xz: relleno de la cabecera del bloque inválido"));
        }
        let lzma = lzma.ok_or(Error::Datos("xz: el bloque no termina en LZMA2"))?;
        let tipo = self.flujo.as_ref().map_or(0, |f| f.tipo_suma);
        self.bloque = Some(Bloque {
            lzma,
            filtros,
            suma: Suma::nueva(tipo)?,
            cabecera: largo as u64,
            declarado_comprimido,
            declarado,
            comprimido: 0,
            producido: 0,
        });
        Ok(())
    }

    fn avanzar_bloque(&mut self) -> Result<(), Error> {
        let Some(b) = self.bloque.as_mut() else { return Ok(()) };
        self.salida.clear();
        self.entregado = 0;
        let sigue = b.lzma.trozo(&mut self.fuente, &mut self.salida, &mut b.comprimido)?;
        for f in b.filtros.iter_mut().rev() {
            f.aplicar(&mut self.salida, !sigue);
        }
        b.suma.agregar(&self.salida);
        b.producido += self.salida.len() as u64;
        if b.declarado.is_some_and(|n| b.producido > n) {
            return Err(Error::Datos("xz: el bloque produce más de lo que declara"));
        }
        if sigue {
            return Ok(());
        }
        let Some(b) = self.bloque.take() else { return Ok(()) };
        if b.declarado.is_some_and(|n| n != b.producido) || b.declarado_comprimido.is_some_and(|n| n != b.comprimido) {
            return Err(Error::Datos("xz: el bloque no mide lo que declara"));
        }
        for _ in 0..(4 - b.comprimido % 4) % 4 {
            if self.fuente.byte_obligado()? != 0 {
                return Err(Error::Datos("xz: relleno del bloque inválido"));
            }
        }
        let esperada = b.suma.terminar();
        let mut leida = vec![0u8; esperada.len()];
        self.fuente.leer_exacto(&mut leida)?;
        if leida != esperada {
            return Err(Error::Datos("xz: la suma del bloque no coincide"));
        }
        if let Some(f) = self.flujo.as_mut() {
            f.bloques += 1;
            f.registros.agregar(&(b.cabecera + b.comprimido + esperada.len() as u64).to_le_bytes());
            f.registros.agregar(&b.producido.to_le_bytes());
        }
        Ok(())
    }

    /// Lee el índice (ya se leyó su primer byte, el cero) y el pie.
    fn indice_y_pie(&mut self) -> Result<(), Error> {
        let Some(flujo) = self.flujo.take() else { return Ok(()) };
        let mut crc = crc32(0, &[0]);
        let mut largo = 1u64;
        let fuente = &mut self.fuente;
        let mut byte = || {
            let b = fuente.byte_obligado()?;
            crc = crc32(crc, &[b]);
            largo += 1;
            Ok(b)
        };
        if numero(&mut byte)? != flujo.bloques {
            return Err(Error::Datos("xz: el índice no cuenta los bloques que hay"));
        }
        let mut registros = Hash::Sha256.resumidor();
        for _ in 0..flujo.bloques {
            let a = numero(&mut byte)?;
            let b = numero(&mut byte)?;
            registros.agregar(&a.to_le_bytes());
            registros.agregar(&b.to_le_bytes());
        }
        while largo % 4 != 0 {
            let b = self.fuente.byte_obligado()?;
            if b != 0 {
                return Err(Error::Datos("xz: relleno del índice inválido"));
            }
            crc = crc32(crc, &[0]);
            largo += 1;
        }
        if registros.terminar() != flujo.registros.terminar() {
            return Err(Error::Datos("xz: el índice no coincide con los bloques"));
        }
        if u32::from_le_bytes(self.fuente.tomar()?) != crc {
            return Err(Error::Datos("xz: la suma del índice no coincide"));
        }
        let pie: [u8; 12] = self.fuente.tomar()?;
        let atras = u32::from_le_bytes([pie[4], pie[5], pie[6], pie[7]]);
        if pie[10..] != *b"YZ"
            || crc32(0, &pie[4..10]).to_le_bytes() != pie[..4]
            || pie[8] != 0
            || pie[9] != flujo.tipo_suma
            || (u64::from(atras) + 1) * 4 != largo + 4
        {
            return Err(Error::Datos("xz: pie de flujo inválido"));
        }
        Ok(())
    }
}

impl<L: Leer> Leer for Xz<L> {
    fn leer(&mut self, destino: &mut [u8]) -> Result<usize, Error> {
        if destino.is_empty() {
            return Ok(0);
        }
        while self.entregado == self.salida.len() {
            if self.fin {
                return Ok(0);
            }
            if self.bloque.is_some() {
                self.avanzar_bloque()?;
            } else if self.flujo.is_some() {
                self.empezar_bloque()?;
            } else {
                self.empezar_flujo()?;
            }
        }
        let n = destino.len().min(self.salida.len() - self.entregado);
        destino[..n].copy_from_slice(&self.salida[self.entregado..self.entregado + n]);
        self.entregado += n;
        Ok(n)
    }
}
