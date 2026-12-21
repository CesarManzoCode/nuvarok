//! El modelo en memoria de un archivo de NTFS: su registro base y todo lo que
//! tiene en registros de extensión, con los atributos ya juntos. Se carga
//! entero, se modifica y se guarda entero (ver `guardado.rs`).

use alloc::vec;
use alloc::vec::Vec;

use crate::bytes::*;
use crate::formato::*;
use crate::registro::*;

/// Un archivo cargado de la MFT.
#[derive(Clone, Debug)]
pub struct Fichero {
    pub numero: u64,
    pub secuencia: u16,
    pub banderas: u16,
    pub lsn: u64,
    pub siguiente_id: u16,
    pub atributos: Vec<Atributo>,
    /// Registros de extensión que tiene (número y secuencia), en orden.
    pub extension: Vec<(u64, u16)>,
    /// Los datos de la `$ATTRIBUTE_LIST` si es no residente (para reutilizar o
    /// liberar sus clústeres al guardar).
    pub lista_no_res: Option<NoRes>,
    /// Número que tuvo la `$ATTRIBUTE_LIST` la última vez.
    pub lista_id: Option<u16>,
}

impl Fichero {
    pub fn nuevo(numero: u64, secuencia: u16, banderas: u16) -> Fichero {
        Fichero {
            numero,
            secuencia,
            banderas,
            lsn: 0,
            siguiente_id: 0,
            atributos: Vec::new(),
            extension: Vec::new(),
            lista_no_res: None,
            lista_id: None,
        }
    }

    pub fn es_directorio(&self) -> bool {
        self.banderas & REG_DIRECTORIO != 0
    }

    /// Índice del atributo de ese tipo y nombre.
    pub fn buscar(&self, tipo: u32, nombre: &[u16]) -> Option<usize> {
        self.atributos.iter().position(|a| a.tipo == tipo && a.nombre == nombre)
    }

    /// Índice del atributo de ese tipo sin nombre.
    pub fn buscar_sin_nombre(&self, tipo: u32) -> Option<usize> {
        self.buscar(tipo, &[])
    }

    /// Índices de todos los atributos de un tipo.
    pub fn todos(&self, tipo: u32) -> Vec<usize> {
        (0..self.atributos.len()).filter(|&i| self.atributos[i].tipo == tipo).collect()
    }

    /// Da un número de atributo nuevo.
    pub fn nuevo_id(&mut self) -> u16 {
        let id = self.siguiente_id;
        self.siguiente_id = self.siguiente_id.wrapping_add(1);
        id
    }

    /// Agrega un atributo (le pone número) y devuelve su índice.
    pub fn agregar(&mut self, mut a: Atributo) -> usize {
        a.id = self.nuevo_id();
        self.atributos.push(a);
        self.atributos.len() - 1
    }

    /// Quita el atributo de un índice.
    pub fn quitar(&mut self, i: usize) -> Atributo {
        self.atributos.remove(i)
    }

    /// El valor de `$STANDARD_INFORMATION`.
    pub fn info(&self) -> Option<&Vec<u8>> {
        self.buscar_sin_nombre(TIPO_INFO_ESTANDAR).and_then(|i| self.atributos[i].valor())
    }

    pub fn info_mut(&mut self) -> Option<&mut Vec<u8>> {
        match self.buscar_sin_nombre(TIPO_INFO_ESTANDAR) {
            Some(i) => self.atributos[i].valor_mut(),
            None => None,
        }
    }

    /// Los atributos de archivo de `$STANDARD_INFORMATION`.
    pub fn atributos_archivo(&self) -> u32 {
        self.info().map(|v| l32(v, 0x20)).unwrap_or(0)
    }

    pub fn poner_atributos_archivo(&mut self, a: u32) {
        if let Some(v) = self.info_mut() {
            e32(v, 0x20, a);
        }
    }

    /// El identificador de seguridad de `$STANDARD_INFORMATION`.
    pub fn id_seguridad(&self) -> u32 {
        self.info().map(|v| if v.len() >= 0x38 { l32(v, 0x34) } else { 0 }).unwrap_or(0)
    }

    /// Los tiempos de `$STANDARD_INFORMATION`: creación, modificación, cambio
    /// de la MFT, acceso (valores NTFS de 100 ns).
    pub fn tiempos(&self) -> [u64; 4] {
        match self.info() {
            Some(v) => [l64(v, 0), l64(v, 8), l64(v, 0x10), l64(v, 0x18)],
            None => [0; 4],
        }
    }

    /// Los datos sin nombre.
    pub fn datos_sin_nombre(&self) -> Option<usize> {
        self.buscar_sin_nombre(TIPO_DATOS)
    }

    /// Cuántos nombres tiene (sin contar los cortos que acompañan a uno largo).
    pub fn cantidad_nombres(&self) -> usize {
        self.atributos
            .iter()
            .filter(|a| a.tipo == TIPO_NOMBRE)
            .filter(|a| a.valor().map(|v| v.len() >= 0x42 && v[0x41] != ESPACIO_DOS).unwrap_or(false))
            .count()
    }

    /// Si el archivo (o directorio) es un punto de reanálisis, su etiqueta.
    pub fn etiqueta_reanalisis(&self) -> Option<u32> {
        let i = self.buscar_sin_nombre(TIPO_REANALISIS)?;
        let v = self.atributos[i].valor()?;
        if v.len() >= 4 { Some(l32(v, 0)) } else { None }
    }
}

// ---------------------------------------------------------------------------
// $FILE_NAME
// ---------------------------------------------------------------------------

/// Un `$FILE_NAME` leído.
#[derive(Clone, Debug)]
pub struct NombreArchivo {
    /// Referencia al directorio padre (número y secuencia).
    pub padre: u64,
    pub creacion: u64,
    pub modificacion: u64,
    pub cambio: u64,
    pub acceso: u64,
    pub asignado: u64,
    pub real: u64,
    pub banderas: u32,
    /// Etiqueta de reanálisis (o tamaño de los atributos extendidos).
    pub reanalisis: u32,
    pub espacio: u8,
    pub nombre: Vec<u16>,
}

impl NombreArchivo {
    pub fn padre_numero(&self) -> u64 {
        self.padre & 0x0000_FFFF_FFFF_FFFF
    }
}

pub fn leer_nombre(v: &[u8]) -> Option<NombreArchivo> {
    if v.len() < 0x42 {
        return None;
    }
    let n = v[0x40] as usize;
    if 0x42 + 2 * n > v.len() {
        return None;
    }
    Some(NombreArchivo {
        padre: l64(v, 0),
        creacion: l64(v, 8),
        modificacion: l64(v, 0x10),
        cambio: l64(v, 0x18),
        acceso: l64(v, 0x20),
        asignado: l64(v, 0x28),
        real: l64(v, 0x30),
        banderas: l32(v, 0x38),
        reanalisis: l32(v, 0x3C),
        espacio: v[0x41],
        nombre: unidades(v, 0x42, n),
    })
}

pub fn armar_nombre(n: &NombreArchivo) -> Vec<u8> {
    let mut v = vec![0u8; 0x42 + 2 * n.nombre.len()];
    e64(&mut v, 0, n.padre);
    e64(&mut v, 8, n.creacion);
    e64(&mut v, 0x10, n.modificacion);
    e64(&mut v, 0x18, n.cambio);
    e64(&mut v, 0x20, n.acceso);
    e64(&mut v, 0x28, n.asignado);
    e64(&mut v, 0x30, n.real);
    e32(&mut v, 0x38, n.banderas);
    e32(&mut v, 0x3C, n.reanalisis);
    v[0x40] = n.nombre.len() as u8;
    v[0x41] = n.espacio;
    for (i, u) in n.nombre.iter().enumerate() {
        e16(&mut v, 0x42 + 2 * i, *u);
    }
    v
}

/// Una referencia de archivo: número de registro en los 48 bits bajos y número
/// de secuencia en los 16 altos.
pub fn referencia(numero: u64, secuencia: u16) -> u64 {
    (numero & 0x0000_FFFF_FFFF_FFFF) | ((secuencia as u64) << 48)
}

pub fn numero_de(referencia: u64) -> u64 {
    referencia & 0x0000_FFFF_FFFF_FFFF
}

// ---------------------------------------------------------------------------
// $ATTRIBUTE_LIST
// ---------------------------------------------------------------------------

/// Una entrada de la lista de atributos.
#[derive(Clone, Debug)]
pub struct EntradaLista {
    pub tipo: u32,
    pub nombre: Vec<u16>,
    pub vcn_ini: u64,
    pub registro: u64,
    pub id: u16,
}

pub fn analizar_lista(v: &[u8]) -> Result<Vec<EntradaLista>, Dano> {
    let mut r = Vec::new();
    let mut off = 0usize;
    while off + 0x1A <= v.len() {
        let largo = l16(v, off + 4) as usize;
        if largo < 0x1A || largo % 8 != 0 || off + largo > v.len() {
            return Err(dano("lista de atributos: largo de entrada inválido", (v.len() - off) as u64, largo as u64));
        }
        let nlen = v[off + 6] as usize;
        let noff = v[off + 7] as usize;
        if nlen > 0 && noff + 2 * nlen > largo {
            return Err(dano("lista de atributos: el nombre sale de la entrada", largo as u64, (noff + 2 * nlen) as u64));
        }
        r.push(EntradaLista {
            tipo: l32(v, off),
            nombre: if nlen > 0 { unidades(v, off + noff, nlen) } else { Vec::new() },
            vcn_ini: l64(v, off + 8),
            registro: l64(v, off + 0x10),
            id: l16(v, off + 0x18),
        });
        off += largo;
    }
    Ok(r)
}

pub fn armar_lista(entradas: &[EntradaLista]) -> Vec<u8> {
    let mut v = Vec::new();
    for e in entradas {
        let largo = alinear8(0x1A + 2 * e.nombre.len());
        let ini = v.len();
        v.resize(ini + largo, 0);
        e32(&mut v, ini, e.tipo);
        e16(&mut v, ini + 4, largo as u16);
        v[ini + 6] = e.nombre.len() as u8;
        v[ini + 7] = 0x1A;
        e64(&mut v, ini + 8, e.vcn_ini);
        e64(&mut v, ini + 0x10, e.registro);
        e16(&mut v, ini + 0x18, e.id);
        for (i, u) in e.nombre.iter().enumerate() {
            e16(&mut v, ini + 0x1A + 2 * i, *u);
        }
    }
    v
}

/// `$STANDARD_INFORMATION` de NTFS 3.x (72 bytes).
pub fn armar_info_estandar(tiempos: [u64; 4], atributos: u32, id_seguridad: u32) -> Vec<u8> {
    let mut v = vec![0u8; 0x48];
    e64(&mut v, 0, tiempos[0]);
    e64(&mut v, 8, tiempos[1]);
    e64(&mut v, 0x10, tiempos[2]);
    e64(&mut v, 0x18, tiempos[3]);
    e32(&mut v, 0x20, atributos);
    e32(&mut v, 0x34, id_seguridad);
    v
}
