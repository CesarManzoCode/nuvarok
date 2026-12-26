//! El BIOS de video: se lee de su memoria flash y de él sale FWSEC, el programa
//! firmado que reserva la región protegida donde vive el GSP.

use alloc::format;
use alloc::vec::Vec;

use controlador::{Causa, Fallo};

use crate::base::Base;
use crate::chip::Generacion;
use crate::falcon;
use crate::fw::{Paquete, Parte, Programa, mas, n16, n32, nt, poner32, trozo};

const FLASH: usize = 0x30_0000;
/// La ventana a la flash.
const LARGO_FLASH: usize = 0x10_0000;
/// Copia de la configuración PCI en los registros; el 0x50 decide si la
/// ventana muestra la flash o su copia en memoria.
const SOMBRA: usize = 0x08_8050;

const ORDEN_FRTS: u32 = 0x15;
const ORDEN_SB: u32 = 0x19;
/// El tipo de la entrada con FWSEC de producción.
const APLICACION_FWSEC: u8 = 0x85;
const LARGO_FIRMA: usize = 384;

pub struct Vbios {
    datos: Vec<u8>,
    /// Lo que mide la primera imagen, y dónde empieza la que la continúa.
    primera: usize,
    continua: Option<usize>,
    pub version: [u8; 5],
}

struct Imagen {
    largo: usize,
    tipo: u8,
    ultima: bool,
}

impl Vbios {
    pub fn leer(b: &Base) -> Result<Vbios, Fallo> {
        b.r.cambiar32(SOMBRA, 1, 0);
        let leido = Vbios::de_flash(b);
        b.r.cambiar32(SOMBRA, 0, 1);
        let de_flash = match leido.and_then(Vbios::entender) {
            Ok(v) => return Ok(v),
            Err(f) => f,
        };
        Vbios::de_memoria(b)
            .and_then(Vbios::entender)
            .map_err(|f| Fallo::nuevo(f.causa, format!("el BIOS de video no se pudo leer: de la flash: {}; de su copia en memoria: {}", de_flash, f)))
    }

    /// Lee las imágenes una por una; `palabra` da los 32 bits de un desplazamiento.
    fn juntar(tope: usize, palabra: impl Fn(usize) -> u32) -> Result<Vec<u8>, Fallo> {
        let mut datos = Vec::new();
        let hasta = |datos: &mut Vec<u8>, fin: usize| -> Result<(), Fallo> {
            if fin > tope {
                return Err(Fallo::protocolo(format!("el BIOS de video dice llegar a {:#x}, más allá de {:#x}", fin, tope)));
            }
            while datos.len() < fin {
                datos.extend_from_slice(&palabra(datos.len()).to_le_bytes());
            }
            Ok(())
        };
        let mut base = 0usize;
        loop {
            // La cabecera de cada imagen está en su primer KiB.
            hasta(&mut datos, mas(base, 0x400)?)?;
            let imagen = Imagen::leer(&datos, base)?;
            hasta(&mut datos, mas(base, imagen.largo)?)?;
            if imagen.ultima {
                return Ok(datos);
            }
            base = mas(base, imagen.largo)?;
            if base >= tope {
                return Err(Fallo::protocolo("el BIOS de video no tiene última imagen"));
            }
        }
    }

    fn de_flash(b: &Base) -> Result<Vec<u8>, Fallo> {
        let r = |d: usize| -> Result<u32, Fallo> {
            if d >= LARGO_FLASH {
                return Err(Fallo::protocolo(format!("la flash apunta a {:#x}, fuera de su ventana", d)));
            }
            Ok(b.r.leer32(FLASH + (d & !3)))
        };
        // Delante del BIOS puede haber una cabecera «NVGI» que dice dónde empieza.
        let inicio = if r(0)? == 0x4947_564e {
            let uno = r(4)?;
            match (uno >> 8) & 0xff {
                1 | 2 => r(((uno >> 16) & 0x7fff) as usize + 4)?,
                3 => {
                    let largo = (r(8)? & 0xf_ffff) as usize;
                    let directorio = mas(r(largo)? as usize, 4096)?;
                    if r(directorio)? != 0x4452_4652 {
                        return Err(Fallo::protocolo("la flash no trae el directorio que anuncia"));
                    }
                    r(mas(directorio, 8)?)?
                }
                otra => return Err(Fallo::no_soportado(&format!("la cabecera de la flash versión {}", otra))),
            }
        } else {
            0
        } as usize;
        if inicio >= LARGO_FLASH || inicio % 4 != 0 {
            return Err(Fallo::protocolo(format!("el BIOS empezaría en {:#x}", inicio)));
        }
        Vbios::juntar(LARGO_FLASH - inicio, |d| b.r.leer32(FLASH + inicio + d))
    }

    /// La copia que el propio BIOS deja en la memoria de video.
    fn de_memoria(b: &Base) -> Result<Vec<u8>, Fallo> {
        let apagada = if b.chip.generacion >= Generacion::Ga100 { 0x82_0c04 } else { 0x02_1c04 };
        if b.r.leer32(apagada) & 1 != 0 {
            return Err(Fallo::nuevo(Causa::Ausente, "este chip no tiene pantalla y no guarda copia del BIOS"));
        }
        let v = b.r.leer32(0x62_5f04);
        if v & 8 == 0 || v & 3 != 1 {
            return Err(Fallo::protocolo(format!("no hay copia del BIOS en memoria de video (0x625f04 = {:#x})", v)));
        }
        let inicio = u64::from(v & 0xffff_ff00) << 8;
        Vbios::juntar(LARGO_FLASH, |d| b.leer_video32(inicio + d as u64))
    }

    fn entender(datos: Vec<u8>) -> Result<Vbios, Fallo> {
        let imagen = Imagen::leer(&datos, 0)?;
        let mut v = Vbios { primera: imagen.largo, continua: None, version: [0; 5], datos };
        let (mut base, mut ultima) = (imagen.largo, imagen.ultima);
        while !ultima {
            let otra = Imagen::leer(&v.datos, base)?;
            if otra.tipo == 0xe0 {
                v.continua = Some(base);
                break;
            }
            ultima = otra.ultima;
            base = mas(base, otra.largo)?;
        }
        if let Ok((en, largo, _)) = v.tabla(b'i') {
            if largo >= 5 {
                let t = v.trozo(en, 5)?;
                v.version = [t[3], t[2], t[1], t[0], t[4]];
            }
        }
        Ok(v)
    }

    /// Un puntero del BIOS: los que pasan de la primera imagen siguen en otra.
    fn lugar(&self, d: usize) -> Result<usize, Fallo> {
        match self.continua {
            Some(base) if d >= self.primera => mas(d - self.primera, base),
            _ => Ok(d),
        }
    }

    fn trozo(&self, d: usize, largo: usize) -> Result<&[u8], Fallo> {
        trozo(&self.datos, self.lugar(d)?, largo, "el BIOS de video")
    }

    fn n32(&self, d: usize) -> Result<u32, Fallo> {
        n32(self.trozo(d, 4)?, 0)
    }

    /// Una entrada de la tabla BIT: dónde está, cuánto mide y su versión.
    fn tabla(&self, id: u8) -> Result<(usize, usize, u8), Fallo> {
        let marca = b"\xff\xb8BIT";
        let bit = self
            .datos
            .windows(marca.len())
            .position(|v| v == marca)
            .ok_or_else(|| Fallo::protocolo("el BIOS de video no tiene la tabla BIT"))?;
        let cabecera = trozo(&self.datos, bit, 12, "la tabla BIT")?;
        let (paso, cuantas) = (usize::from(cabecera[9]), usize::from(cabecera[10]));
        for n in 0..cuantas {
            let e = trozo(&self.datos, bit + 12 + n * paso, 6, "una entrada BIT")?;
            if e[0] == id {
                return Ok((usize::from(n16(e, 4)?), usize::from(n16(e, 2)?), e[1]));
            }
        }
        Err(Fallo::protocolo(format!("la tabla BIT no tiene la entrada «{}»", char::from(id))))
    }

    /// Dónde está la descripción de FWSEC.
    fn fwsec(&self) -> Result<usize, Fallo> {
        let (en, largo, version) = self.tabla(b'p')?;
        if version != 2 || largo < 4 {
            return Err(Fallo::no_soportado(&format!("la tabla de programas del BIOS versión {} de {} bytes", version, largo)));
        }
        let tabla = self.n32(en)? as usize;
        let c = self.trozo(tabla, 4)?;
        let (cabecera, paso, cuantas) = (usize::from(c[1]), usize::from(c[2]), usize::from(c[3]));
        for n in 0..cuantas {
            let e = self.trozo(tabla + cabecera + n * paso, 6)?;
            if e[0] == APLICACION_FWSEC {
                return nt(e, 2);
            }
        }
        Err(Fallo::protocolo("el BIOS de video no trae FWSEC"))
    }

    /// Prepara FWSEC para reservar la región (`frts`: dónde y cuánto) o, sin
    /// ella, para deshacer lo hecho al apagar. `cargador` es el genérico, que
    /// solo usan los FWSEC de Turing.
    pub fn programa(&self, b: &Base, frts: Option<(u64, u64)>, cargador: Option<&[u8]>) -> Result<Programa, Fallo> {
        let desc = self.fwsec()?;
        let cabecera = self.n32(desc)?;
        if cabecera & 1 == 0 {
            return Err(Fallo::protocolo(format!("la descripción de FWSEC no es válida ({:#x})", cabecera)));
        }
        let (version, largo) = ((cabecera >> 8) & 0xff, (cabecera >> 16) as usize);
        let c = |n: usize| self.n32(desc + n * 4);
        let ct = |n: usize| Ok::<usize, Fallo>(self.n32(desc + n * 4)? as usize);
        let nombre = if frts.is_some() { "FWSEC-FRTS" } else { "FWSEC-SB" };
        let p = match version {
            2 => {
                let interfaz = ct(4)?;
                let (codigo, seguro, seguro_largo) = (ct(6)?, c(8)?, ct(9)?);
                let (datos, datos_base, datos_largo) = (ct(10)?, c(11)?, ct(12)?);
                let imagen = self.trozo(mas(desc, largo)?, mas(codigo, datos_largo)?)?.to_vec();
                let libre = codigo.checked_sub(seguro_largo).ok_or_else(|| Fallo::protocolo("FWSEC: la parte segura es mayor que el código"))?;
                let archivo = cargador.ok_or_else(|| Fallo::nuevo(Causa::FaltaFirmware, "este FWSEC necesita el cargador genérico (gen_bootloader)"))?;
                let paquete = Paquete::leer(archivo)?;
                let g = |n: usize| nt(paquete.todo, mas(paquete.cabecera, n * 4)?);
                let programa = trozo(paquete.datos, g(2)?, g(3)?, "el cargador genérico")?.to_vec();
                let mut p = Programa {
                    nombre,
                    imagen,
                    libre: Parte { imagen: 0, destino: c(5)?, largo: libre },
                    seguro: Parte { imagen: 0, destino: seguro, largo: seguro_largo },
                    datos: Parte { imagen: datos, destino: datos_base, largo: datos_largo },
                    arranque: (g(0)? as u32).checked_mul(256).ok_or_else(|| Fallo::protocolo("la etiqueta del cargador genérico no cabe"))?,
                    firma_en_datos: 0,
                    motor: 0,
                    ucodigo: 0,
                    cargador: Some(programa),
                };
                ordenar(&mut p, interfaz, frts)?;
                p
            }
            3 => {
                let (firma, interfaz) = (ct(2)?, ct(3)?);
                let (codigo_base, codigo, datos_base, datos) = (c(4)?, ct(5)?, c(7)?, ct(8)?);
                let e = self.trozo(desc + 0x24, 6)?;
                let (motor, ucodigo, cuantas, versiones) = (u32::from(n16(e, 0)?), u32::from(e[2]), usize::from(e[3]), u32::from(n16(e, 4)?));
                let n = falcon::elegir_firma_fwsec(b, versiones, motor, ucodigo)?;
                if n >= cuantas {
                    return Err(Fallo::protocolo(format!("FWSEC trae {} firmas y toca la {}", cuantas, n)));
                }
                let sello = self.trozo(desc + 0x2c + n * LARGO_FIRMA, LARGO_FIRMA)?.to_vec();
                let mut imagen = self.trozo(mas(desc, largo)?, mas(codigo, datos)?)?.to_vec();
                crate::fw::poner(&mut imagen, mas(codigo, firma)?, &sello)?;
                let datos = datos.next_multiple_of(256);
                imagen.resize(mas(codigo, datos)?, 0);
                let mut p = Programa {
                    nombre,
                    imagen,
                    libre: Parte::default(),
                    seguro: Parte { imagen: 0, destino: codigo_base, largo: codigo },
                    datos: Parte { imagen: codigo, destino: datos_base, largo: datos },
                    arranque: 0,
                    firma_en_datos: firma as u32,
                    motor,
                    ucodigo,
                    cargador: None,
                };
                ordenar(&mut p, interfaz, frts)?;
                p
            }
            otra => return Err(Fallo::no_soportado(&format!("FWSEC con descripción versión {}", otra))),
        };
        Ok(p)
    }
}

/// Escribe en los datos de FWSEC qué tiene que hacer.
fn ordenar(p: &mut Programa, interfaz: usize, frts: Option<(u64, u64)>) -> Result<(), Fallo> {
    let base = p.datos.imagen;
    let tabla = mas(base, interfaz)?;
    let c: [u8; 4] = trozo(&p.imagen, tabla, 4, "la interfaz de FWSEC")?.try_into().unwrap_or([0; 4]);
    if c[0] != 1 {
        return Err(Fallo::no_soportado(&format!("la interfaz de FWSEC versión {}", c[0])));
    }
    for n in 0..usize::from(c[3]) {
        let e = tabla + usize::from(c[1]) + n * usize::from(c[2]);
        // 4: el lugar por donde se le pasan órdenes.
        if n32(&p.imagen, e)? != 4 {
            continue;
        }
        let mapa = mas(base, nt(&p.imagen, e + 4)?)?;
        let orden = mas(base, nt(&p.imagen, mas(mapa, 8)?)?)?;
        let (que, region) = match frts {
            Some((donde, largo)) => (ORDEN_FRTS, [1, 20, (donde >> 12) as u32, (largo >> 12) as u32, 2]),
            None => (ORDEN_SB, [0; 5]),
        };
        poner32(&mut p.imagen, mas(mapa, 0x2c)?, que)?;
        for (n, v) in [1u32, 24, 0, 0, 0, 2].into_iter().enumerate() {
            poner32(&mut p.imagen, mas(orden, n * 4)?, v)?;
        }
        if frts.is_some() {
            for (n, v) in region.into_iter().enumerate() {
                poner32(&mut p.imagen, mas(orden, 24 + n * 4)?, v)?;
            }
        }
        return Ok(());
    }
    Err(Fallo::protocolo("FWSEC no tiene por dónde recibir órdenes"))
}

impl Imagen {
    fn leer(d: &[u8], base: usize) -> Result<Imagen, Fallo> {
        let marca = n16(d, base)?;
        if ![0xaa55, 0xbb77, 0x4e56].contains(&marca) {
            return Err(Fallo::protocolo(format!("en {:#x} no empieza una imagen de BIOS ({:#06x})", base, marca)));
        }
        let pcir = mas(base, usize::from(n16(d, mas(base, 0x18)?)?))?;
        let c = trozo(d, pcir, 0x18, "la cabecera PCI de la imagen")?;
        if ![*b"PCIR", *b"RGIS", *b"NPDS"].iter().any(|m| c.starts_with(m)) {
            return Err(Fallo::protocolo(format!("la imagen de BIOS en {:#x} no tiene cabecera PCI", base)));
        }
        let mut imagen = Imagen { largo: usize::from(n16(c, 0x10)?) * 512, tipo: c[0x14], ultima: c[0x15] & 0x80 != 0 };
        if imagen.tipo == 0x70 {
            imagen.ultima = true;
        } else {
            let otra = mas(pcir, usize::from(n16(c, 0x0a)?))?.next_multiple_of(16);
            if let Some(n) = d.get(otra..).filter(|n| n.len() >= 0x0b && n.starts_with(b"NPDE")) {
                imagen.largo = usize::from(n16(n, 8)?) * 512;
                imagen.ultima = n[0x0a] & 0x80 != 0;
            }
        }
        if imagen.largo == 0 {
            return Err(Fallo::protocolo(format!("la imagen de BIOS en {:#x} mide cero", base)));
        }
        Ok(imagen)
    }
}
