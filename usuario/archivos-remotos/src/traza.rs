//! Cómo viaja cada dato.

use alloc::vec::Vec;

use comun::archivos::{Atributos, Cambios, Desenlace, ErrorArchivos, Permisos, Tiempo, TipoNodo};

/// Lo que falta al leer un mensaje más corto de lo que dice.
pub fn roto() -> ErrorArchivos {
    ErrorArchivos::Corrupto { texto: "mensaje ilegible de la carpeta compartida", numero: 0 }
}

#[derive(Default)]
pub struct Escritor(pub Vec<u8>);

impl Escritor {
    pub fn u8(&mut self, v: u8) -> &mut Escritor {
        self.0.push(v);
        self
    }

    pub fn u16(&mut self, v: u16) -> &mut Escritor {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn u32(&mut self, v: u32) -> &mut Escritor {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn u64(&mut self, v: u64) -> &mut Escritor {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn bytes(&mut self, b: &[u8]) -> &mut Escritor {
        self.u32(b.len() as u32);
        self.0.extend_from_slice(b);
        self
    }

    pub fn tiempo(&mut self, t: Tiempo) -> &mut Escritor {
        self.u64(t.segundos as u64).u32(t.nanosegundos)
    }

    pub fn atributos(&mut self, a: &Atributos) -> &mut Escritor {
        self.u64(a.nodo).u8(de_tipo(a.tipo)).u16(a.permisos.0).u32(a.dueno).u32(a.grupo);
        self.u64(a.tamano).u32(a.enlaces).u64(a.bloques);
        self.tiempo(a.acceso).tiempo(a.modificacion).tiempo(a.cambio).tiempo(a.creacion)
    }

    pub fn cambios(&mut self, c: &Cambios) -> &mut Escritor {
        let tiempos = [c.acceso, c.modificacion, c.cambio, c.creacion];
        let mut hay = u32::from(c.permisos.is_some())
            | u32::from(c.dueno.is_some()) << 1
            | u32::from(c.grupo.is_some()) << 2
            | u32::from(c.tamano.is_some()) << 3;
        for (i, t) in tiempos.iter().enumerate() {
            hay |= u32::from(t.is_some()) << (4 + i);
        }
        self.u32(hay).u16(c.permisos.map_or(0, |p| p.0));
        self.u32(c.dueno.unwrap_or(0)).u32(c.grupo.unwrap_or(0)).u64(c.tamano.unwrap_or(0));
        for t in tiempos {
            self.tiempo(t.unwrap_or_default());
        }
        self
    }

    pub fn desenlace(&mut self, d: Desenlace) -> &mut Escritor {
        self.u64(d.nodo).u32(d.enlaces_restantes)
    }
}

pub struct Lector<'a>(pub &'a [u8]);

impl<'a> Lector<'a> {
    fn fijo<const N: usize>(&mut self) -> Result<[u8; N], ErrorArchivos> {
        let (b, resto) = self.0.split_first_chunk::<N>().ok_or_else(roto)?;
        self.0 = resto;
        Ok(*b)
    }

    pub fn u8(&mut self) -> Result<u8, ErrorArchivos> {
        Ok(u8::from_le_bytes(self.fijo()?))
    }

    pub fn u16(&mut self) -> Result<u16, ErrorArchivos> {
        Ok(u16::from_le_bytes(self.fijo()?))
    }

    pub fn u32(&mut self) -> Result<u32, ErrorArchivos> {
        Ok(u32::from_le_bytes(self.fijo()?))
    }

    pub fn u64(&mut self) -> Result<u64, ErrorArchivos> {
        Ok(u64::from_le_bytes(self.fijo()?))
    }

    pub fn bytes(&mut self) -> Result<&'a [u8], ErrorArchivos> {
        let largo = self.u32()? as usize;
        let (b, resto) = self.0.split_at_checked(largo).ok_or_else(roto)?;
        self.0 = resto;
        Ok(b)
    }

    pub fn tiempo(&mut self) -> Result<Tiempo, ErrorArchivos> {
        let segundos = self.u64()? as i64;
        let nanosegundos = self.u32()?.min(999_999_999);
        Ok(Tiempo { segundos, nanosegundos })
    }

    pub fn atributos(&mut self) -> Result<Atributos, ErrorArchivos> {
        let nodo = self.u64()?;
        let tipo = a_tipo(self.u8()?)?;
        let permisos = Permisos::desde_bits(self.u16()?);
        let (dueno, grupo) = (self.u32()?, self.u32()?);
        let (tamano, enlaces, bloques) = (self.u64()?, self.u32()?, self.u64()?);
        Ok(Atributos {
            nodo,
            tipo,
            permisos,
            dueno,
            grupo,
            tamano,
            enlaces,
            bloques,
            aparato: None,
            acceso: self.tiempo()?,
            modificacion: self.tiempo()?,
            cambio: self.tiempo()?,
            creacion: self.tiempo()?,
        })
    }

    pub fn cambios(&mut self) -> Result<Cambios, ErrorArchivos> {
        let hay = self.u32()?;
        let si = |bit: u32| hay & (1 << bit) != 0;
        let permisos = Permisos::desde_bits(self.u16()?);
        let (dueno, grupo, tamano) = (self.u32()?, self.u32()?, self.u64()?);
        let (acceso, modificacion) = (self.tiempo()?, self.tiempo()?);
        let (cambio, creacion) = (self.tiempo()?, self.tiempo()?);
        Ok(Cambios {
            permisos: si(0).then_some(permisos),
            dueno: si(1).then_some(dueno),
            grupo: si(2).then_some(grupo),
            tamano: si(3).then_some(tamano),
            acceso: si(4).then_some(acceso),
            modificacion: si(5).then_some(modificacion),
            cambio: si(6).then_some(cambio),
            creacion: si(7).then_some(creacion),
        })
    }

    pub fn desenlace(&mut self) -> Result<Desenlace, ErrorArchivos> {
        Ok(Desenlace { nodo: self.u64()?, enlaces_restantes: self.u32()? })
    }
}

const TIPOS: [TipoNodo; 7] = [
    TipoNodo::Archivo,
    TipoNodo::Directorio,
    TipoNodo::EnlaceSimbolico,
    TipoNodo::AparatoBloques,
    TipoNodo::AparatoCaracteres,
    TipoNodo::Tuberia,
    TipoNodo::Enchufe,
];

pub fn de_tipo(t: TipoNodo) -> u8 {
    TIPOS.iter().position(|x| *x == t).map_or(0, |i| i as u8)
}

/// Los aparatos de una carpeta ajena no se montan como aparatos de aquí.
pub fn a_tipo(n: u8) -> Result<TipoNodo, ErrorArchivos> {
    match TIPOS.get(usize::from(n)) {
        Some(TipoNodo::AparatoBloques | TipoNodo::AparatoCaracteres) => Ok(TipoNodo::Archivo),
        Some(t) => Ok(*t),
        None => Err(roto()),
    }
}

/// Los errores que no llevan más datos, en el orden de su código menos 1.
const SIMPLES: [ErrorArchivos; 20] = [
    ErrorArchivos::NoExiste,
    ErrorArchivos::YaExiste,
    ErrorArchivos::NoEsDirectorio,
    ErrorArchivos::EsDirectorio,
    ErrorArchivos::DirectorioNoVacio,
    ErrorArchivos::SinPermiso,
    ErrorArchivos::NoPermitido,
    ErrorArchivos::SoloLectura,
    ErrorArchivos::SinEspacio,
    ErrorArchivos::NombreLargo,
    ErrorArchivos::NombreInvalido,
    ErrorArchivos::DemasiadosEnlaces,
    ErrorArchivos::ArchivoGrande,
    ErrorArchivos::Ocupado,
    ErrorArchivos::CruceDeVolumenes,
    ErrorArchivos::NoSoportado,
    ErrorArchivos::NodoInvalido,
    ErrorArchivos::ArgumentoInvalido,
    ErrorArchivos::EnlaceLargo,
    ErrorArchivos::SinMemoria,
];

/// El código y el número con que viaja un error.
pub fn de_error(e: ErrorArchivos) -> (u32, u64) {
    let numero = match e {
        ErrorArchivos::Corrupto { numero, .. } => numero,
        _ => 0,
    };
    let codigo = SIMPLES.iter().position(|x| *x == e).map_or(100, |i| i as u32 + 1);
    (codigo, numero)
}

pub fn a_error(codigo: u32, numero: u64) -> ErrorArchivos {
    let simple = codigo.checked_sub(1).and_then(|i| SIMPLES.get(i as usize));
    simple.copied().unwrap_or(ErrorArchivos::Corrupto { texto: "falló la carpeta compartida", numero })
}
