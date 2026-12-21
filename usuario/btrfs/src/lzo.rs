//! Descompresión LZO1X y el empaquetado en segmentos que usa Btrfs, escritos
//! a partir de la descripción pública del flujo LZO1X (ver I-034).
//!
//! Btrfs guarda una extensión LZO así: 4 bytes con el largo total (incluidos
//! ellos mismos) y después segmentos, cada uno con 4 bytes de largo y un
//! flujo LZO1X independiente que descomprime a lo sumo un sector. La
//! cabecera de un segmento nunca cruza el final de un sector: si al sector le
//! quedan menos de 4 bytes, el resto es relleno y el segmento empieza en el
//! sector siguiente.

use alloc::vec::Vec;

pub type Error = &'static str;

struct Lector<'a> {
    d: &'a [u8],
    p: usize,
}

impl<'a> Lector<'a> {
    fn byte(&mut self) -> Result<usize, Error> {
        if self.p >= self.d.len() {
            return Err("lzo: el flujo se acaba antes de tiempo");
        }
        let b = self.d[self.p] as usize;
        self.p += 1;
        Ok(b)
    }

    fn le16(&mut self) -> Result<usize, Error> {
        let a = self.byte()?;
        let b = self.byte()?;
        Ok(a | (b << 8))
    }

    /// Largo extendido: cada byte cero suma 255 y el primero distinto de cero
    /// termina y se suma.
    fn largo_extendido(&mut self, base: usize) -> Result<usize, Error> {
        let mut n = base;
        loop {
            let b = self.byte()?;
            if b == 0 {
                n += 255;
                if n > (1 << 24) {
                    return Err("lzo: largo extendido absurdo");
                }
            } else {
                return Ok(n + b);
            }
        }
    }
}

fn copiar_literales(l: &mut Lector<'_>, salida: &mut Vec<u8>, n: usize, limite: usize) -> Result<(), Error> {
    if l.p + n > l.d.len() {
        return Err("lzo: literales más allá del final del flujo");
    }
    if salida.len() + n > limite {
        return Err("lzo: los datos descomprimidos pasan del tamaño esperado");
    }
    salida.extend_from_slice(&l.d[l.p..l.p + n]);
    l.p += n;
    Ok(())
}

fn copiar_coincidencia(salida: &mut Vec<u8>, distancia: usize, largo: usize, inicio: usize, limite: usize) -> Result<(), Error> {
    if distancia == 0 || distancia > salida.len() - inicio {
        return Err("lzo: distancia hacia antes del comienzo");
    }
    if salida.len() + largo > limite {
        return Err("lzo: los datos descomprimidos pasan del tamaño esperado");
    }
    let desde = salida.len() - distancia;
    for i in 0..largo {
        let b = salida[desde + i];
        salida.push(b);
    }
    Ok(())
}

/// Descomprime un flujo LZO1X agregando a `salida` (sin pasar de `limite`
/// bytes en total). Las distancias no pueden ir antes de `salida.len()` al
/// empezar.
pub fn lzo1x(entrada: &[u8], salida: &mut Vec<u8>, limite: usize) -> Result<(), Error> {
    let inicio = salida.len();
    let mut l = Lector { d: entrada, p: 0 };
    // Cuántos literales copió la última instrucción (0, 1..3 o 4 = muchos).
    let mut estado: usize;
    let primero = l.byte()?;
    if primero > 17 {
        let n = primero - 17;
        copiar_literales(&mut l, salida, n, limite)?;
        estado = if n < 4 { n } else { 4 };
    } else {
        l.p = 0;
        estado = 0;
    }
    loop {
        let t = l.byte()?;
        let (distancia, largo, siguiente);
        if t < 16 {
            if estado == 0 {
                // Corrida larga de literales.
                let n = if t == 0 { l.largo_extendido(15)? } else { t };
                copiar_literales(&mut l, salida, n + 3, limite)?;
                estado = 4;
                continue;
            } else if estado < 4 {
                let h = l.byte()?;
                distancia = (h << 2) + ((t >> 2) & 3) + 1;
                largo = 2;
                siguiente = t & 3;
            } else {
                let h = l.byte()?;
                distancia = (h << 2) + ((t >> 2) & 3) + 2049;
                largo = 3;
                siguiente = t & 3;
            }
        } else if t < 32 {
            let n = t & 7;
            let largo_base = if n == 0 { l.largo_extendido(7)? } else { n };
            let v = l.le16()?;
            let d = 16384 + ((t & 8) << 11) + (v >> 2);
            if d == 16384 {
                // Fin del flujo.
                return Ok(());
            }
            distancia = d;
            largo = largo_base + 2;
            siguiente = v & 3;
        } else if t < 64 {
            let n = t & 31;
            let largo_base = if n == 0 { l.largo_extendido(31)? } else { n };
            let v = l.le16()?;
            distancia = (v >> 2) + 1;
            largo = largo_base + 2;
            siguiente = v & 3;
        } else if t < 128 {
            let h = l.byte()?;
            distancia = (h << 3) + ((t >> 2) & 7) + 1;
            largo = 3 + ((t >> 5) & 1);
            siguiente = t & 3;
        } else {
            let h = l.byte()?;
            distancia = (h << 3) + ((t >> 2) & 7) + 1;
            largo = 5 + ((t >> 5) & 3);
            siguiente = t & 3;
        }
        copiar_coincidencia(salida, distancia, largo, inicio, limite)?;
        copiar_literales(&mut l, salida, siguiente, limite)?;
        estado = siguiente;
    }
}

/// Descomprime una extensión LZO de Btrfs a exactamente `largo` bytes (lo que
/// falte al final se completa con ceros, como un archivo con cola sin datos).
pub fn descomprimir(entrada: &[u8], largo: usize, sector: usize) -> Result<Vec<u8>, Error> {
    if entrada.len() < 4 {
        return Err("lzo: extensión sin cabecera");
    }
    let total = u32::from_le_bytes([entrada[0], entrada[1], entrada[2], entrada[3]]) as usize;
    if total > entrada.len() || total < 4 {
        return Err("lzo: el largo total de la cabecera no cabe en la extensión");
    }
    let mut salida = Vec::with_capacity(largo);
    let mut p = 4usize;
    while p < total && salida.len() < largo {
        let resto_sector = sector - (p % sector);
        if resto_sector < 4 {
            p += resto_sector;
            if p >= total {
                break;
            }
        }
        if p + 4 > total {
            return Err("lzo: cabecera de segmento cortada");
        }
        let n = u32::from_le_bytes([entrada[p], entrada[p + 1], entrada[p + 2], entrada[p + 3]]) as usize;
        p += 4;
        if n == 0 || p + n > total {
            return Err("lzo: segmento más largo que la extensión");
        }
        let antes = salida.len();
        // Cada segmento es un flujo independiente: sus distancias no pueden ir
        // a segmentos anteriores.
        let mut trozo = Vec::with_capacity(sector);
        lzo1x(&entrada[p..p + n], &mut trozo, largo - antes)?;
        salida.extend_from_slice(&trozo);
        p += n;
    }
    if salida.len() > largo {
        salida.truncate(largo);
    }
    salida.resize(largo, 0);
    Ok(salida)
}
