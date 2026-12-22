//! Compresor de páginas de la familia LZ77, orientado a bytes: rápido y sin
//! tablas de entropía, que es lo que conviene a la memoria comprimida (I-040).
//!
//! Formato, una secuencia tras otra: una ficha (4 bits altos = literales, 4
//! bajos = largo de la copia menos `MINIMO`), las extensiones del largo de
//! literales (bytes 255 seguidos de uno menor) cuando los 4 bits valen 15, los
//! literales, la distancia de la copia en 2 bytes (little endian, nunca 0) y
//! las extensiones del largo de la copia. La última secuencia son solo
//! literales: el flujo acaba después de ellos.

/// Copia más corta que vale la pena.
const MINIMO: usize = 4;
/// Bits de la tabla de posiciones.
const BITS_TABLA: u32 = 11;

/// Tabla de posiciones del compresor, para no crearla en cada página.
pub struct Compresor {
    tabla: [u16; 1 << BITS_TABLA],
}

impl Default for Compresor {
    fn default() -> Compresor {
        Compresor { tabla: [0; 1 << BITS_TABLA] }
    }
}

fn cuatro(v: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([v[i], v[i + 1], v[i + 2], v[i + 3]])
}

struct Salida<'a> {
    destino: &'a mut [u8],
    largo: usize,
}

impl Salida<'_> {
    fn byte(&mut self, b: u8) -> Option<()> {
        *self.destino.get_mut(self.largo)? = b;
        self.largo += 1;
        Some(())
    }

    fn extension(&mut self, mut resto: usize) -> Option<()> {
        while resto >= 255 {
            self.byte(255)?;
            resto -= 255;
        }
        self.byte(resto as u8)
    }

    fn secuencia(&mut self, literales: &[u8], copia: Option<(usize, usize)>) -> Option<()> {
        let l = literales.len();
        let c = copia.map_or(0, |(_, largo)| largo - MINIMO);
        self.byte(((l.min(15) as u8) << 4) | c.min(15) as u8)?;
        if l >= 15 {
            self.extension(l - 15)?;
        }
        self.destino.get_mut(self.largo..self.largo + l)?.copy_from_slice(literales);
        self.largo += l;
        if let Some((distancia, _)) = copia {
            self.byte(distancia as u8)?;
            self.byte((distancia >> 8) as u8)?;
            if c >= 15 {
                self.extension(c - 15)?;
            }
        }
        Some(())
    }
}

impl Compresor {
    /// Comprime `origen` (de menos de 64 KiB) en `destino`. `None` si no cabe:
    /// quien llama mide `destino` con lo más que le sirve guardar.
    pub fn comprimir(&mut self, origen: &[u8], destino: &mut [u8]) -> Option<usize> {
        debug_assert!(origen.len() < usize::from(u16::MAX));
        self.tabla.fill(0);
        let mut salida = Salida { destino, largo: 0 };
        let mut desde = 0usize;
        let mut i = 0usize;
        // Cuantos más intentos seguidos sin copia, más largo el paso: los datos
        // que no comprimen se recorren deprisa.
        let mut fallos = 0usize;
        while i + MINIMO <= origen.len() {
            let v = cuatro(origen, i);
            let h = (v.wrapping_mul(2654435761) >> (32 - BITS_TABLA)) as usize;
            let candidato = usize::from(self.tabla[h]);
            self.tabla[h] = (i + 1) as u16;
            if candidato == 0 || cuatro(origen, candidato - 1) != v {
                fallos += 1;
                i += 1 + (fallos >> 6);
                continue;
            }
            fallos = 0;
            let de = candidato - 1;
            let mut largo = MINIMO;
            while i + largo < origen.len() && origen[de + largo] == origen[i + largo] {
                largo += 1;
            }
            salida.secuencia(&origen[desde..i], Some((i - de, largo)))?;
            i += largo;
            desde = i;
        }
        salida.secuencia(&origen[desde..], None)?;
        Some(salida.largo)
    }
}

fn largo_extendido(datos: &[u8], i: &mut usize, base: usize) -> Option<usize> {
    let mut largo = base;
    if base == 15 {
        loop {
            let b = *datos.get(*i)?;
            *i += 1;
            largo = largo.checked_add(usize::from(b))?;
            if b != 255 {
                break;
            }
        }
    }
    Some(largo)
}

/// Descomprime `datos` en `destino`. `false` si el flujo está dañado o no llena
/// exactamente `destino`; nunca escribe ni lee fuera de los dos.
pub fn descomprimir(datos: &[u8], destino: &mut [u8]) -> bool {
    descomprimir_opcion(datos, destino).is_some()
}

fn descomprimir_opcion(datos: &[u8], destino: &mut [u8]) -> Option<()> {
    let mut i = 0usize;
    let mut o = 0usize;
    loop {
        let ficha = *datos.get(i)?;
        i += 1;
        let l = largo_extendido(datos, &mut i, usize::from(ficha >> 4))?;
        destino.get_mut(o..o.checked_add(l)?)?.copy_from_slice(datos.get(i..i.checked_add(l)?)?);
        i += l;
        o += l;
        if i == datos.len() {
            return (o == destino.len()).then_some(());
        }
        let distancia = usize::from(*datos.get(i)?) | usize::from(*datos.get(i + 1)?) << 8;
        i += 2;
        let c = largo_extendido(datos, &mut i, usize::from(ficha & 15))?.checked_add(MINIMO)?;
        if distancia == 0 || distancia > o || o.checked_add(c)? > destino.len() {
            return None;
        }
        // Byte a byte: la copia puede solaparse con lo que ella misma escribe.
        for k in o..o + c {
            destino[k] = destino[k - distancia];
        }
        o += c;
    }
}
