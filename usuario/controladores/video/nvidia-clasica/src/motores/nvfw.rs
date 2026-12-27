//! Los archivos de `nvidia/<chip>/`: el envoltorio de los microcódigos firmados
//! (alta seguridad, HS), los descriptores de los que arranca el ACR (LS) y las
//! listas de registros. Todo viene de un archivo, así que se lee comprobando
//! largos. Formatos: I-128.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::{Fallo, Firmware};

/// La carpeta de cada chip.
pub fn carpeta(conjunto: u16) -> Option<&'static str> {
    Some(match conjunto {
        0x120 => "nvidia/gm200",
        0x124 => "nvidia/gm204",
        0x126 => "nvidia/gm206",
        0x130 => "nvidia/gp100",
        0x132 => "nvidia/gp102",
        0x134 => "nvidia/gp104",
        0x136 => "nvidia/gp106",
        0x137 => "nvidia/gp107",
        0x138 => "nvidia/gp108",
        0x140 => "nvidia/gv100",
        _ => return None,
    })
}

/// Un archivo con su nombre, para que el fallo lo diga.
pub struct Archivo {
    pub nombre: String,
    pub datos: Vec<u8>,
}

impl Archivo {
    pub fn leer(fw: &Firmware, nombre: String) -> Result<Archivo, Fallo> {
        let datos = fw.leer(&nombre)?;
        Ok(Archivo { nombre, datos })
    }

    fn corto(&self, donde: usize) -> Fallo {
        Fallo::protocolo(format!("el firmware «{}» no se entiende: algo cae en {donde:#x} y mide {:#x}", self.nombre, self.datos.len()))
    }

    pub fn palabra(&self, d: u32) -> Result<u32, Fallo> {
        let d = d as usize;
        let p = d.checked_add(4).and_then(|f| self.datos.get(d..f)).ok_or_else(|| self.corto(d))?;
        Ok(u32::from_le_bytes([p[0], p[1], p[2], p[3]]))
    }

    pub fn trozo(&self, d: u32, largo: u32) -> Result<&[u8], Fallo> {
        let d = d as usize;
        d.checked_add(largo as usize).and_then(|f| self.datos.get(d..f)).ok_or_else(|| self.corto(d))
    }

    /// La cabecera común: magia, dónde está la cabecera propia, y dónde y
    /// cuánto son los datos.
    fn cabecera(&self) -> Result<(u32, u32, u32, u32), Fallo> {
        Ok((self.palabra(0)?, self.palabra(12)?, self.palabra(16)?, self.palabra(20)?))
    }
}

/// Suma de dos campos de un archivo.
fn mas(a: &Archivo, x: u32, y: u32) -> Result<u32, Fallo> {
    x.checked_add(y).ok_or_else(|| a.corto(x as usize))
}

/// Un cargador chico, que trae lo demás por DMA.
pub struct Cargador {
    pub entrada: u32,
    pub codigo: Vec<u8>,
}

impl Cargador {
    pub fn de(a: &Archivo) -> Result<Cargador, Fallo> {
        let (_, cab, datos, _) = a.cabecera()?;
        let etiqueta = a.palabra(cab)?;
        let desde = a.palabra(mas(a, cab, 8)?)?;
        let largo = a.palabra(mas(a, cab, 12)?)?;
        let codigo = a.trozo(mas(a, datos, desde)?, largo)?.to_vec();
        if etiqueta > 0xffff || codigo.is_empty() {
            return Err(Fallo::protocolo(format!("el cargador «{}» no se entiende (etiqueta {etiqueta:#x})", a.nombre)));
        }
        Ok(Cargador { entrada: etiqueta << 8, codigo })
    }
}

/// Un microcódigo firmado de alta seguridad.
pub struct Firmado {
    pub imagen: Vec<u8>,
    /// Dónde va la firma en la imagen, y las dos que hay.
    donde_firma: usize,
    produccion: Vec<u8>,
    depuracion: Vec<u8>,
    /// El código sin firmar: dónde y cuánto.
    pub abierto: (u32, u32),
    /// El firmado: dónde está en la imagen, dónde se pone y cuánto.
    pub seguro: (u32, u32, u32),
    pub datos: (u32, u32),
}

impl Firmado {
    pub fn de(a: &Archivo) -> Result<Firmado, Fallo> {
        let (magia, cab, datos, largo) = a.cabecera()?;
        let campo = |i: u32| a.palabra(mas(a, cab, i * 4)?);
        let (dep_en, dep_largo, prod_en, prod_largo) = (campo(0)?, campo(1)?, campo(2)?, campo(3)?);
        let (mut donde, mut corrida) = (campo(4)?, campo(5)?);
        match magia {
            // Aquí los dos últimos son dónde leer el dato, no el dato.
            0x0000_10de => (donde, corrida) = (a.palabra(donde)?, a.palabra(corrida)?),
            0x3b1d_14f0 => {}
            _ => return Err(Fallo::protocolo(format!("el firmware «{}» empieza con {magia:#010x}", a.nombre))),
        }
        let carga = campo(6)?;
        let de_carga = |i: u32| a.palabra(mas(a, carga, i * 4)?);
        let partes = de_carga(4)?;
        if partes == 0 || partes > 16 {
            return Err(Fallo::protocolo(format!("el firmware «{}» dice tener {partes} partes", a.nombre)));
        }
        let (parte, largo_parte) = (de_carga(5)?, de_carga(5 + partes)?);
        let imagen = a.trozo(datos, largo)?.to_vec();
        let f = Firmado {
            donde_firma: donde as usize,
            produccion: a.trozo(mas(a, prod_en, corrida)?, prod_largo)?.to_vec(),
            depuracion: if dep_largo >= prod_largo { a.trozo(mas(a, dep_en, corrida)?, prod_largo)?.to_vec() } else { Vec::new() },
            abierto: (de_carga(0)?, de_carga(1)?),
            seguro: (parte, parte.checked_next_multiple_of(0x100).unwrap_or(u32::MAX), largo_parte),
            datos: (de_carga(2)?, de_carga(3)?),
            imagen,
        };
        let cabe = |d: u32, l: u32| d.checked_add(l).is_some_and(|x| x as usize <= f.imagen.len());
        let firma_cabe = f.donde_firma.checked_add(f.produccion.len()).is_some_and(|x| x <= f.imagen.len());
        if !cabe(f.abierto.0, f.abierto.1) || !cabe(f.seguro.0, f.seguro.2) || !cabe(f.datos.0, f.datos.1) || !firma_cabe {
            return Err(Fallo::protocolo(format!("el firmware «{}» describe partes que no trae", a.nombre)));
        }
        Ok(f)
    }

    /// Pone en la imagen la firma que pide esta pieza.
    pub fn firmar(&mut self, de_depuracion: bool) -> Result<(), Fallo> {
        let firma = if de_depuracion { &self.depuracion } else { &self.produccion };
        if firma.is_empty() {
            return Err(Fallo::no_soportado("una gráfica de depuración: el firmware no trae su firma"));
        }
        let d = self.donde_firma;
        if let Some(sitio) = self.imagen.get_mut(d..d + firma.len()) {
            sitio.copy_from_slice(firma);
        }
        Ok(())
    }
}

/// Un microcódigo que arranca el ACR: imagen, firma y dónde queda cada parte.
pub struct Atendido {
    /// Su número para el ACR.
    pub numero: u32,
    pub firma: Vec<u8>,
    pub imagen: Vec<u8>,
    pub cargador: u32,
    pub cargador_en: u32,
    pub programa: u32,
    pub programa_largo: u32,
    pub entrada: u32,
    pub codigo: (u32, u32),
    pub datos: (u32, u32),
    pub banderas: u32,
}

/// Lo que mide un campo, completado a 256 bytes.
fn a256(v: u32) -> u32 {
    v.checked_next_multiple_of(0x100).unwrap_or(u32::MAX)
}

impl Atendido {
    /// FECS y GPCCS: cargador, código y datos en archivos aparte.
    pub fn suelto(fw: &Firmware, carpeta: &str, nombre: &str, numero: u32, banderas: u32) -> Result<Atendido, Fallo> {
        let leer = |parte: &str| Archivo::leer(fw, format!("{carpeta}/gr/{nombre}_{parte}.bin"));
        let (bl, codigo, datos, firma) = (leer("bl")?, leer("inst")?, leer("data")?, leer("sig")?);
        let (_, cab, en, _) = bl.cabecera()?;
        let etiqueta = bl.palabra(cab)?;
        let cargador = a256(bl.palabra(mas(&bl, cab, 12)?)?);
        let (largo_codigo, largo_datos) = (a256(codigo.datos.len() as u32), a256(datos.datos.len() as u32));
        // El cargador se completa con ceros si el archivo acaba antes.
        let resto = bl.datos.get(en as usize..).ok_or_else(|| bl.corto(en as usize))?;
        let mut imagen = resto[..resto.len().min(cargador as usize)].to_vec();
        imagen.resize(cargador as usize, 0);
        imagen.extend_from_slice(&codigo.datos);
        imagen.resize(cargador as usize + largo_codigo as usize, 0);
        imagen.extend_from_slice(&datos.datos);
        imagen.resize(cargador as usize + largo_codigo as usize + largo_datos as usize, 0);
        Ok(Atendido {
            numero,
            firma: firma.datos,
            imagen,
            cargador,
            cargador_en: etiqueta.wrapping_shl(8),
            programa: cargador,
            programa_largo: largo_codigo + largo_datos,
            entrada: 0,
            codigo: (0, largo_codigo),
            datos: (largo_codigo, largo_datos),
            banderas,
        })
    }

    /// El sistema de SEC2: una imagen, su descriptor y su firma.
    pub fn descrito(desc: &Archivo, imagen: Archivo, firma: Archivo, numero: u32) -> Result<Atendido, Fallo> {
        // Tras cuatro campos y la fecha (64 bytes).
        let campo = |i: u32| desc.palabra(80 + i * 4);
        let a = Atendido {
            numero,
            firma: firma.datos,
            cargador: a256(campo(1)?),
            cargador_en: campo(2)?,
            programa: campo(4)?,
            programa_largo: a256(campo(5)?),
            entrada: campo(7)?,
            codigo: (campo(9)?, campo(10)?),
            datos: (campo(11)?, campo(12)?),
            banderas: 0,
            imagen: imagen.datos,
        };
        let total = u64::from(a.programa) + u64::from(a.datos.0) + u64::from(a.datos.1);
        if total > a.imagen.len() as u64 || a.ucodigo().is_none() {
            return Err(Fallo::protocolo(format!("el descriptor «{}» no va con su imagen", desc.nombre)));
        }
        Ok(a)
    }

    /// Cuánto es código (con su cargador) y cuánto datos.
    pub fn ucodigo(&self) -> Option<(u32, u32)> {
        let codigo = a256(self.datos.0).checked_add(self.cargador)?;
        Some((codigo, self.programa_largo.checked_add(self.cargador)?.checked_sub(codigo)?))
    }
}

/// Un registro de `sw_ctx` y `sw_nonctx`.
pub type Escritura = (u32, u32);

/// `sw_nonctx` y `sw_bundle_init`: dirección y valor.
pub fn pares(a: &Archivo) -> Vec<Escritura> {
    a.datos.chunks_exact(8).map(|p| (u32::from_le_bytes([p[0], p[1], p[2], p[3]]), u32::from_le_bytes([p[4], p[5], p[6], p[7]]))).collect()
}

/// `sw_ctx`: dirección, índice y valor.
pub fn ternas(a: &Archivo) -> Vec<Escritura> {
    a.datos.chunks_exact(12).map(|p| (u32::from_le_bytes([p[0], p[1], p[2], p[3]]), u32::from_le_bytes([p[8], p[9], p[10], p[11]]))).collect()
}
