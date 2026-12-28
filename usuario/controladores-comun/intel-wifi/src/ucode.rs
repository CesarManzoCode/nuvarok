//! El archivo del firmware (`iwlwifi-….ucode`): qué hay que copiar al chip y qué
//! sabe hacer.
//!
//! Los hay de dos formas: la vieja, una cabecera con cinco tamaños, y la de
//! campos (TLV), con las secciones de cada imagen, lo que el firmware sabe
//! (`api`, `capa`) y la versión de cada orden suya. Nada se cree sin medirlo.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;

use controlador::Fallo;

use crate::datos::{en8, en16, en32, rebanada};

const FIRMA: u32 = 0x0a4c_5749;
/// Entre las secciones del primer procesador y las del segundo.
pub const SEPARADOR_CPU: u32 = 0xffff_cccc;
/// Entre las secciones del segundo procesador y las que se paginan.
pub const SEPARADOR_PAGINAS: u32 = 0xaaaa_bbbb;
/// El bit con que una dirección del chip se lee por su caché.
pub const POR_CACHE: u32 = 0xc000_0000;

/// Dónde empiezan el código y los datos en los firmware sin secciones.
const CODIGO: u32 = 0x00_0000;
const DATOS: u32 = 0x80_0000;

/// 32 bloques de 32 KiB.
const PAGINADO_MAX: u32 = 0x10_0000;

const PALABRAS_API: usize = 4;
const PALABRAS_CAPA: usize = 5;

/// Las imágenes que puede traer un archivo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clase {
    /// La de trabajo.
    Normal,
    /// La de calibrar, en los chips que arrancan en dos pasos.
    Inicio,
    /// La que se deja mientras la máquina duerme.
    Dormida,
}

#[derive(Clone, Debug)]
pub struct Seccion {
    /// Adónde va en el chip, o un separador.
    pub destino: u32,
    donde: Range<usize>,
}

/// Qué calibraciones hacer (TLV 22).
#[derive(Clone, Copy, Debug, Default)]
pub struct Calibrar {
    pub flujo: u32,
    pub evento: u32,
}

/// Los punteros que un firmware DVM da a sus registros de sucesos y de errores.
#[derive(Clone, Copy, Debug, Default)]
pub struct Punteros {
    pub sucesos: u32,
    pub sucesos_largo: u32,
    pub errores: u32,
}

pub struct Ucode {
    pub nombre: String,
    archivo: Vec<u8>,
    /// Lo que el archivo dice de sí mismo.
    pub letrero: String,
    pub version: String,
    /// La generación de la interfaz: el número del nombre del archivo.
    pub api_mayor: u32,
    imagenes: [Vec<Seccion>; 3],
    calibrar: [Calibrar; 3],
    /// Bytes que cada imagen pagina.
    pub paginado: [u32; 3],
    ordenes: Vec<[u8; 4]>,
    /// La revisión más nueva de las tablas del equipo que admite cada orden.
    revisiones: Vec<[u8; 4]>,
    api: [u32; PALABRAS_API],
    capa: [u32; PALABRAS_CAPA],
    iml: Range<usize>,
    pnvm: Range<usize>,
    pub banderas: u32,
    /// La configuración de la radio que pide el firmware, si la trae.
    pub radio: Option<u32>,
    pub sonda_max: u32,
    pub canales_busqueda: u32,
    pub estaciones: u32,
    pub enlaces: u32,
    pub balizas: u32,
    pub claves_grupo: u32,
    /// Procesadores: con dos, se cargan los dos.
    pub procesadores: u32,
    /// Registros de errores del UMAC y de los LMAC, si el archivo los dice.
    pub errores_umac: u32,
    pub errores_lmac: [u32; 2],
    pub punteros_normal: Punteros,
    pub punteros_inicio: Punteros,
    pub sensibilidad_mejorada: bool,
    pub calibracion_largo: u32,
    pub recuperar: Option<(u32, u32)>,
    pub avisos: Vec<String>,
}

impl Ucode {
    pub fn leer(nombre: &str, archivo: Vec<u8>) -> Result<Ucode, Fallo> {
        let mut u = Ucode {
            nombre: String::from(nombre),
            archivo: Vec::new(),
            letrero: String::new(),
            version: String::new(),
            api_mayor: 0,
            imagenes: [Vec::new(), Vec::new(), Vec::new()],
            calibrar: [Calibrar::default(); 3],
            paginado: [0; 3],
            ordenes: Vec::new(),
            revisiones: Vec::new(),
            api: [0; PALABRAS_API],
            capa: [0; PALABRAS_CAPA],
            iml: 0..0,
            pnvm: 0..0,
            banderas: 0,
            radio: None,
            sonda_max: 200,
            canales_busqueda: 40,
            estaciones: 0,
            enlaces: 0,
            balizas: 0,
            claves_grupo: 0,
            procesadores: 1,
            errores_umac: 0,
            errores_lmac: [0; 2],
            punteros_normal: Punteros::default(),
            punteros_inicio: Punteros::default(),
            sensibilidad_mejorada: false,
            calibracion_largo: 18,
            recuperar: None,
            avisos: Vec::new(),
        };
        if archivo.len() < 24 {
            return Err(Fallo::protocolo(format!("{}: mide {} bytes, no es un firmware", nombre, archivo.len())));
        }
        if en32(&archivo, 0) == 0 {
            u.con_campos(&archivo)?;
        } else {
            u.sin_campos(&archivo)?;
        }
        if u.imagenes[0].is_empty() {
            return Err(Fallo::protocolo(format!("{}: no trae ninguna sección de la imagen de trabajo", nombre)));
        }
        let paginas = u.paginado[0];
        if paginas > PAGINADO_MAX || paginas % 4096 != 0 {
            return Err(Fallo::protocolo(format!("{}: dice paginar {} bytes, que no son páginas o pasan de {}", nombre, paginas, PAGINADO_MAX)));
        }
        u.archivo = archivo;
        Ok(u)
    }

    /// La forma vieja: 24 bytes de cabecera hasta la interfaz 2 y 28 después.
    fn sin_campos(&mut self, d: &[u8]) -> Result<(), Fallo> {
        let version = en32(d, 0);
        self.api_mayor = version >> 8 & 0xff;
        self.version = format!("{}.{}.{}.{}", version >> 24, version >> 16 & 0xff, self.api_mayor, version & 0xff);
        let cabeza = if self.api_mayor <= 2 { 24 } else { 28 };
        let primero = cabeza - 20;
        let mut en = cabeza;
        let partes = [(0usize, CODIGO), (0, DATOS), (1, CODIGO), (1, DATOS)];
        for (n, (imagen, destino)) in partes.into_iter().enumerate() {
            let largo = en32(d, primero + 4 * n) as usize;
            let fin = en.checked_add(largo).filter(|f| *f <= d.len());
            let Some(fin) = fin else {
                return Err(Fallo::protocolo(format!("{}: la parte {} dice medir {} bytes y no caben", self.nombre, n, largo)));
            };
            if largo != 0 {
                self.imagenes[imagen].push(Seccion { destino, donde: en..fin });
            }
            en = fin;
        }
        if en != d.len() {
            return Err(Fallo::protocolo(format!("{}: mide {} bytes y su cabecera dice {}", self.nombre, d.len(), en)));
        }
        Ok(())
    }

    fn con_campos(&mut self, d: &[u8]) -> Result<(), Fallo> {
        if en32(d, 4) != FIRMA || d.len() < 88 {
            return Err(Fallo::protocolo(format!("{}: la firma es {:#010x} y no la de un firmware Intel", self.nombre, en32(d, 4))));
        }
        let letrero = rebanada(d, 8, 64);
        let hasta = letrero.iter().position(|b| *b == 0).unwrap_or(letrero.len());
        self.letrero = String::from_utf8_lossy(&letrero[..hasta]).into_owned();
        let version = en32(d, 72);
        self.api_mayor = version >> 8 & 0xff;
        self.version = format!("{}.{}.{}.{} compilación {}", version >> 24, version >> 16 & 0xff, self.api_mayor, version & 0xff, en32(d, 76));

        let mut en = 88usize;
        while en + 8 <= d.len() {
            let (tipo, largo) = (en32(d, en), en32(d, en + 4) as usize);
            let desde = en + 8;
            let fin = desde.checked_add(largo).filter(|f| *f <= d.len());
            let Some(fin) = fin else {
                return Err(Fallo::protocolo(format!("{}: el campo {} en {:#x} dice medir {} bytes y no caben", self.nombre, tipo, en, largo)));
            };
            self.campo(tipo, &d[desde..fin], desde..fin);
            en = fin.saturating_add(3) & !3;
        }
        Ok(())
    }

    fn campo(&mut self, tipo: u32, v: &[u8], donde: Range<usize>) {
        let w = |n: usize| en32(v, 4 * n);
        let mal = |u: &mut Ucode| u.avisos.push(format!("el campo {} del firmware mide {} bytes", tipo, v.len()));
        match tipo {
            1..=4 => {
                let imagen = usize::from(tipo > 2);
                let destino = if tipo & 1 == 1 { CODIGO } else { DATOS };
                self.imagenes[imagen].push(Seccion { destino, donde });
            }
            6 => self.sonda_max = w(0),
            // En los DVM dice que sabe de P2P; el 6 ya fijó lo demás.
            7 if v.is_empty() => self.banderas |= 1,
            8 => self.punteros_normal.sucesos = w(0),
            9 => self.punteros_normal.sucesos_largo = w(0),
            10 => self.punteros_normal.errores = w(0),
            11 => self.punteros_inicio.sucesos = w(0),
            12 => self.punteros_inicio.sucesos_largo = w(0),
            13 => self.punteros_inicio.errores = w(0),
            14 => self.sensibilidad_mejorada = true,
            15 => self.calibracion_largo = w(0),
            16 | 17 => {
                let destino = if tipo == 16 { CODIGO } else { DATOS };
                self.imagenes[2].push(Seccion { destino, donde });
            }
            18 => {
                if v.len() < 4 {
                    return mal(self);
                }
                self.banderas = w(0);
            }
            19..=21 | 24..=26 => {
                if v.len() < 4 {
                    return mal(self);
                }
                let imagen = match tipo {
                    19 | 24 => 0,
                    20 | 25 => 1,
                    _ => 2,
                };
                self.imagenes[imagen].push(Seccion { destino: w(0), donde: donde.start + 4..donde.end });
            }
            22 => {
                if v.len() < 12 {
                    return mal(self);
                }
                if let Some(c) = self.calibrar.get_mut(w(0) as usize) {
                    *c = Calibrar { flujo: w(1), evento: w(2) };
                }
            }
            23 => self.radio = Some(w(0)),
            27 => self.procesadores = w(0),
            29 => match self.api.get_mut(w(0) as usize) {
                Some(p) => *p |= w(1),
                None => self.avisos.push(format!("el firmware anuncia un grupo {} de interfaz que no se conoce", w(0))),
            },
            30 => match self.capa.get_mut(w(0) as usize) {
                Some(p) => *p |= w(1),
                None => self.avisos.push(format!("el firmware anuncia un grupo {} de capacidades que no se conoce", w(0))),
            },
            31 => self.canales_busqueda = w(0),
            32 => self.paginado[0] = w(0),
            36 => {
                if v.len() < 12 {
                    return mal(self);
                }
                self.version = if w(0) >= 35 { format!("{}.{:08x}.{}", w(0), w(1), w(2)) } else { format!("{}.{}.{}", w(0), w(1), w(2)) };
                self.api_mayor = w(0);
            }
            48 => self.ordenes.extend(v.chunks_exact(4).map(|c| [c[0], c[1], c[2], c[3]])),
            52 => self.iml = donde,
            54 => self.errores_umac = w(0) & !POR_CACHE,
            55 => self.errores_lmac[0] = w(0) & !POR_CACHE,
            57 if v.len() >= 8 => self.recuperar = Some((w(0), w(1))),
            73 => self.revisiones.extend(v.chunks_exact(4).map(|c| [c[0], c[1], c[2], c[3]])),
            74 => self.pnvm = donde,
            100 => self.estaciones = w(0),
            101 => self.enlaces = w(0),
            102 => self.balizas = w(0),
            103 => self.claves_grupo = w(0),
            // Lo demás es de depuración o dice algo que este código no usa.
            _ => {}
        }
    }

    pub fn secciones(&self, clase: Clase) -> &[Seccion] {
        &self.imagenes[clase as usize]
    }

    pub fn calibrar(&self, clase: Clase) -> Calibrar {
        self.calibrar[clase as usize]
    }

    pub fn paginas(&self, clase: Clase) -> u32 {
        self.paginado[clase as usize]
    }

    pub fn bytes(&self, s: &Seccion) -> &[u8] {
        self.archivo.get(s.donde.clone()).unwrap_or(&[])
    }

    /// El cargador que AX210 y posteriores ejecutan antes del firmware.
    pub fn iml(&self) -> &[u8] {
        self.archivo.get(self.iml.clone()).unwrap_or(&[])
    }

    /// Los datos de la plataforma que vienen dentro del archivo.
    pub fn pnvm(&self) -> &[u8] {
        self.archivo.get(self.pnvm.clone()).unwrap_or(&[])
    }

    /// La interfaz tiene el cambio `n`.
    pub fn api(&self, n: u32) -> bool {
        bit(&self.api, n)
    }

    /// El firmware sabe hacer `n`.
    pub fn capa(&self, n: u32) -> bool {
        bit(&self.capa, n)
    }

    fn orden(&self, grupo: u8, orden: u8) -> Option<&[u8; 4]> {
        // El grupo 0 se manda como el 1 y el archivo puede decir cualquiera.
        self.ordenes.iter().find(|o| o[0] == orden && (o[1] == grupo || grupo <= 1 && o[1] <= 1))
    }

    /// La versión de la orden, o `falta` si el archivo no la dice.
    pub fn version_orden(&self, grupo: u8, orden: u8, falta: u8) -> u8 {
        match self.orden(grupo, orden).map(|o| o[2]) {
            Some(v) if v != 99 => v,
            _ => falta,
        }
    }

    /// Hasta qué revisión de su tabla admite esa orden, venga de UEFI o del ACPI, o
    /// `falta` si el archivo no lo dice.
    pub fn revision_equipo(&self, grupo: u8, orden: u8, uefi: bool, falta: u8) -> u8 {
        self.revisiones.iter().find(|r| r[0] == orden && r[1] == grupo).map_or(falta, |r| r[if uefi { 3 } else { 2 }])
    }

    /// La versión de lo que el firmware contesta o avisa con esa orden.
    pub fn version_aviso(&self, grupo: u8, orden: u8, falta: u8) -> u8 {
        match self.orden(grupo, orden).map(|o| o[3]) {
            Some(v) if v != 99 => v,
            _ => falta,
        }
    }
}

fn bit(palabras: &[u32], n: u32) -> bool {
    palabras.get((n / 32) as usize).is_some_and(|p| p >> (n % 32) & 1 == 1)
}

/// Lo que un PNVM trae para un chip.
#[derive(Default)]
pub struct Pnvm {
    pub version: u32,
    pub trozos: Vec<Vec<u8>>,
}

/// Busca en un PNVM (archivo o campo del firmware) la parte del SKU que dijo el
/// firmware y del MAC y la radio que hay. `Ok(None)` si no viene.
pub fn buscar_pnvm(d: &[u8], sku: [u32; 3], tipo_mac: u16, tipo_radio: u16) -> Result<Option<Pnvm>, Fallo> {
    let campos = trocear(d)?;
    let mut n = 0;
    while n < campos.len() {
        let (tipo, v) = (campos[n].0, campos[n].1);
        n += 1;
        if tipo != 64 || [en32(v, 0), en32(v, 4), en32(v, 8)] != sku || v.len() < 12 {
            continue;
        }
        let mut hallado = Pnvm::default();
        let mut es = false;
        while let Some((tipo, v)) = campos.get(n).copied() {
            match tipo {
                64 => break,
                62 => hallado.version = en32(v, 0),
                58 if v.len() >= 4 => es |= en16(v, 0) == tipo_mac && en16(v, 2) == tipo_radio,
                // La primera palabra es un destino que ya no se usa.
                19 if v.len() > 4 && en32(v, 0) != 0xdddd_eeee => {
                    if hallado.trozos.len() == 64 {
                        return Err(Fallo::protocolo("el PNVM trae más de 64 trozos"));
                    }
                    hallado.trozos.push(Vec::from(&v[4..]));
                }
                _ => {}
            }
            n += 1;
        }
        if es && !hallado.trozos.is_empty() {
            return Ok(Some(hallado));
        }
    }
    Ok(None)
}

/// Lo mismo en la tabla de potencia reducida que el fabricante del equipo deja en
/// una variable de UEFI (sin su cabecera): solo la separa por SKU.
pub fn buscar_reducida(d: &[u8], sku: [u32; 3]) -> Result<Option<Pnvm>, Fallo> {
    let mut hallado = Pnvm::default();
    let mut suya = false;
    for (tipo, v) in trocear(d)? {
        match tipo {
            64 if suya && !hallado.trozos.is_empty() => break,
            64 => suya = v.len() >= 12 && [en32(v, 0), en32(v, 4), en32(v, 8)] == sku,
            7 if suya => {
                // Destino y largo de lo que sigue.
                let datos = v.get(8..).filter(|x| x.len() == en32(v, 4) as usize);
                let Some(datos) = datos.filter(|_| hallado.trozos.len() < 64) else {
                    return Err(Fallo::protocolo("la tabla de potencia reducida trae un trozo que no mide lo que dice"));
                };
                hallado.trozos.push(Vec::from(datos));
            }
            _ => {}
        }
    }
    Ok((!hallado.trozos.is_empty()).then_some(hallado))
}

fn trocear(d: &[u8]) -> Result<Vec<(u32, &[u8])>, Fallo> {
    let mut campos = Vec::new();
    let mut en = 0usize;
    while en + 8 <= d.len() {
        let largo = en32(d, en + 4) as usize;
        let desde = en + 8;
        let Some(fin) = desde.checked_add(largo).filter(|f| *f <= d.len()) else {
            return Err(Fallo::protocolo(format!("PNVM: el campo {} en {:#x} dice medir {} bytes y no caben", en32(d, en), en, largo)));
        };
        campos.push((en32(d, en), &d[desde..fin]));
        en = fin.saturating_add(3) & !3;
    }
    if en8(d, 0) == 0 && campos.is_empty() {
        return Err(Fallo::protocolo("PNVM: vacío"));
    }
    Ok(campos)
}
