//! Texas Instruments TAS2563 y TAS2781: amplificadores por I²C. Lo que se
//! escribe al encender y al apagar lo trae un archivo de la placa («RCA»): una
//! lista de perfiles, cada uno con bloques de escrituras. El programa de su DSP
//! y la calibración del altavoz vienen aparte y son opcionales.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::familias::sonido::{Enlace, TipoPunto};
use controlador::{Con, Fallo};
use nv::tiempo::Duracion;

use crate::acceso::Acceso;
use crate::chip::{Chip, DefPunto, Entorno, Escala};
use crate::tas_cal;
use crate::tas_dsp::{Calibracion, Programa};

const REINICIO: u32 = 0x01;
/// Volumen digital del TAS2781: atenuación de 0,5 dB por paso.
const VOLUMEN_2781: u32 = 0x1a;
/// Volumen digital del TAS2563: un factor de 32 bits en la página 2.
const VOLUMEN_2563: u32 = 0x020c;
const ATENUACION: Escala = Escala { cero: 0, minimo: 200, paso: -50 };
/// El factor del TAS2563 cada 2 dB, de -64 a 0 dB.
const FACTORES: [u32; 33] = [
    0x000a566d, 0x000d03a7, 0x0010624d, 0x0014a050, 0x0019f786, 0x0020b0bc, 0x0029279d, 0x0033cf8d,
    0x004139d3, 0x00521d50, 0x00676044, 0x0082248a, 0x00a3d70a, 0x00ce4328, 0x0103ab3d, 0x0146e75d,
    0x019b8c27, 0x02061b89, 0x028c423f, 0x03352529, 0x0409c2b0, 0x05156d68, 0x06666666, 0x080e9f96,
    0x0a24b062, 0x0cc509ab, 0x10137987, 0x143d1362, 0x197a967f, 0x2013739e, 0x28619ae9, 0x32d64617,
    0x40000000,
];

/// Los tipos de bloque que se usan.
const ANTES_DE_APAGAR: u8 = 3;
const ANTES_DE_ENCENDER: u8 = 4;

struct Bloque {
    aparato: u8,
    tipo: u8,
    ordenes: u32,
    datos: Vec<u8>,
}

struct Perfil {
    inicio: bool,
    bloques: Vec<Bloque>,
}

fn malo() -> Fallo {
    Fallo::protocolo("el archivo de perfiles del amplificador no tiene la forma esperada")
}

fn palabra(d: &[u8], p: usize) -> Result<u32, Fallo> {
    let b = d.get(p..p.saturating_add(4)).and_then(|b| <[u8; 4]>::try_from(b).ok()).ok_or_else(malo)?;
    Ok(u32::from_be_bytes(b))
}

fn byte(d: &[u8], p: usize) -> Result<u8, Fallo> {
    d.get(p).copied().ok_or_else(malo)
}

fn perfiles(imagen: &[u8]) -> Result<Vec<Perfil>, Fallo> {
    if palabra(imagen, 0)? as usize != imagen.len() {
        return Err(malo());
    }
    let version = palabra(imagen, 8)?;
    if version < 0x103 {
        return Err(Fallo::no_soportado("un archivo de perfiles anterior a la versión 0x103"));
    }
    // Tamaño, suma, versión, versión del programa (8), plataforma, familia,
    // reservado, número de aparatos y 8 direcciones.
    let mut p = 32;
    let cuantos = palabra(imagen, p)? as usize;
    p += 4;
    if cuantos > 64 {
        return Err(malo());
    }
    let mut tamanos = [0usize; 64];
    for t in tamanos.iter_mut() {
        *t = palabra(imagen, p)? as usize;
        p += 4;
    }
    let mut salida = Vec::with_capacity(cuantos);
    for &tamano in tamanos.iter().take(cuantos) {
        let fin = p.checked_add(tamano).ok_or_else(malo)?;
        let d = imagen.get(p..fin).ok_or_else(malo)?;
        p = fin;
        let mut q = 0;
        let mut inicio = false;
        if version >= 0x105 {
            inicio = d.get(..64).ok_or_else(malo)?.windows(4).any(|v| v == b"init");
            q = 64;
        }
        let n = palabra(d, q)?;
        q += 4;
        let mut bloques = Vec::new();
        for _ in 0..n {
            let aparato = byte(d, q)?;
            let tipo = byte(d, q + 1)?;
            let largo = palabra(d, q + 4)? as usize;
            let ordenes = palabra(d, q + 8)?;
            q += 12;
            let datos = d.get(q..q.checked_add(largo).ok_or_else(malo)?).ok_or_else(malo)?;
            q += largo;
            bloques.push(Bloque { aparato, tipo, ordenes, datos: Vec::from(datos) });
        }
        salida.push(Perfil { inicio, bloques });
    }
    Ok(salida)
}

pub(crate) fn registro(libro: u8, pagina: u8, reg: u8) -> u32 {
    u32::from(libro) << 16 | u32::from(pagina) << 8 | u32::from(reg)
}

/// Ejecuta las órdenes de un bloque.
pub(crate) fn ejecutar(a: &Acceso, datos: &[u8], ordenes: u32) -> Result<(), Fallo> {
    let mut d = datos;
    for _ in 0..ordenes {
        let tipo = byte(d, 1)?;
        let cuantos = usize::from(u16::from_be_bytes([byte(d, 2)?, byte(d, 3)?]));
        let usado = match tipo {
            // Escrituras sueltas: libro, página, registro y valor.
            1 => {
                for i in 0..cuantos {
                    let p = 4 + 4 * i;
                    let r = registro(byte(d, p)?, byte(d, p + 1)?, byte(d, p + 2)?);
                    a.escribir(r, u32::from(byte(d, p + 3)?))?;
                }
                4 + 4 * cuantos
            }
            // Una tira de bytes seguidos.
            2 => {
                let r = registro(byte(d, 4)?, byte(d, 5)?, byte(d, 6)?);
                a.escribir_bloque(r, d.get(8..8 + cuantos).ok_or_else(malo)?)?;
                8 + cuantos
            }
            // Una espera en milisegundos.
            3 => {
                nv::hilo::dormir(Duracion::desde_ms(cuantos.min(1000) as u64));
                4
            }
            // Cambio de bits: máscara, libro, página, registro y valor.
            4 => {
                let r = registro(byte(d, 4)?, byte(d, 5)?, byte(d, 6)?);
                a.cambiar(r, u32::from(byte(d, 3)?), u32::from(byte(d, 7)?))?;
                8
            }
            _ => return Err(Fallo::no_soportado(&format!("la orden {tipo} del archivo de perfiles"))),
        };
        d = d.get(usado..).ok_or_else(malo)?;
    }
    Ok(())
}

pub struct Tas {
    nuevo: bool,
    puntos: [DefPunto; 1],
    perfiles: Vec<Perfil>,
}

impl Tas {
    /// `nuevo` es el TAS2781; si no, el TAS2563.
    pub fn nuevo(nuevo: bool) -> Tas {
        let puntos = [DefPunto::salida(TipoPunto::Altavoz, "Altavoces", 2, 0)];
        Tas { nuevo, puntos, perfiles: Vec::new() }
    }

    /// Los bloques de un tipo del perfil, para este aparato o para todos.
    fn aplicar(a: &Acceso, perfil: &Perfil, tipo: u8) -> Result<(), Fallo> {
        for b in &perfil.bloques {
            if b.tipo == tipo && b.aparato & 0x3f <= 1 {
                ejecutar(a, &b.datos, b.ordenes)?;
            }
        }
        Ok(())
    }

    /// El programa del DSP y la calibración, si están. Sin ellos el
    /// amplificador suena solo con los perfiles.
    fn dsp(&self, a: &Acceso, e: &mut Entorno) -> Result<(), Fallo> {
        let base = if self.nuevo { "tas2781" } else { "tas2563" };
        let nombre = format!("{base}_coef.bin");
        let programa = match e.firmware.leer(&nombre).and_then(|i| Programa::leer(&i)) {
            Ok(p) => p,
            Err(f) => {
                e.diario.anotar(&format!("{}: sin programa del DSP ({nombre}): {}", self.nombre(), f.texto));
                return Ok(());
            }
        };
        programa.cargar(a).con(&nombre)?;
        // Primero lo que la fábrica dejó en UEFI; si no, el archivo.
        let (posicion, cuantos) = e.maquina.posicion;
        let de_fabrica = if self.nuevo {
            tas_cal::tas2781(&e.maquina, posicion, cuantos, programa.basico(), programa.parametros)
        } else {
            tas_cal::tas2563(&e.maquina, posicion)
        };
        if let Some(c) = de_fabrica {
            return c.aplicar(a, self.nuevo).con("calibración de UEFI");
        }
        let nombre = format!("{base}_cal_0x{:02x}.bin", e.indice);
        match e.firmware.leer(&nombre).and_then(|i| Calibracion::leer(&i)) {
            Ok(c) => c.aplicar(a, self.nuevo).con(&nombre),
            Err(f) => {
                e.diario.anotar(&format!("{}: sin calibración ({nombre}): {}", self.nombre(), f.texto));
                Ok(())
            }
        }
    }

    fn en_uso(&self) -> Option<&Perfil> {
        self.perfiles.iter().find(|p| !p.inicio)
    }
}

impl Chip for Tas {
    fn nombre(&self) -> String {
        String::from(if self.nuevo { "TAS2781" } else { "TAS2563" })
    }

    fn puntos(&self) -> &[DefPunto] {
        &self.puntos
    }

    fn es_amplificador(&self) -> bool {
        true
    }

    fn arrancar(&mut self, a: &Acceso, e: &mut Entorno) -> Result<(), Fallo> {
        let archivo = if self.nuevo { "tas2781RCA1.bin" } else { "tas2563RCA1.bin" };
        // Sin sus perfiles no hay secuencia de encendido.
        let imagen = e.firmware.leer(archivo).con(archivo)?;
        self.perfiles = perfiles(&imagen).con(archivo)?;
        a.escribir(REINICIO, 1).con("reiniciar el amplificador")?;
        nv::hilo::dormir(Duracion::desde_ms(2));
        a.olvidar();
        if let Some(p) = self.perfiles.iter().find(|p| p.inicio) {
            Self::aplicar(a, p, ANTES_DE_ENCENDER).con("perfil de inicio")?;
        }
        self.dsp(a, e)
    }

    fn configurar(&mut self, _a: &Acceso, _punto: usize, _enlace: &Enlace, _e: &mut Entorno) -> Result<(), Fallo> {
        // El formato del enlace viene en el perfil.
        Ok(())
    }

    fn activar(&mut self, a: &Acceso, _punto: usize, si: bool, _e: &mut Entorno) -> Result<(), Fallo> {
        let perfil = self.en_uso().ok_or_else(|| Fallo::protocolo("el archivo no trae un perfil de reproducción"))?;
        Self::aplicar(a, perfil, if si { ANTES_DE_ENCENDER } else { ANTES_DE_APAGAR })
    }

    fn volumen(&mut self, a: &Acceso, _punto: usize, volumen: u32, silencio: bool) -> Result<Option<i32>, Fallo> {
        let mudo = silencio || volumen == 0;
        if self.nuevo {
            let (crudo, decimas) = ATENUACION.crudo(volumen);
            a.escribir(VOLUMEN_2781, if mudo { 200 } else { crudo })?;
            return Ok(Some(decimas));
        }
        let i = (volumen.min(100) as usize * 32 + 50) / 100;
        let factor = if mudo { 0 } else { FACTORES.get(i).copied().unwrap_or(0) };
        a.escribir_bloque(VOLUMEN_2563, &factor.to_be_bytes())?;
        Ok(Some((i as i32 - 32) * 20))
    }
}
