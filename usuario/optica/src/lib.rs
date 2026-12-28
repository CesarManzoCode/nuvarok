//! Unidades ópticas sobre órdenes SCSI (MMC): sirve con cualquier unidad que se
//! alcance por un `Ejecutor`, venga por USB, SATA (ATAPI) o SCSI.
//!
//! - Aquí: el disco puesto, su índice y sesiones, datos y audio, la bandeja, la
//!   velocidad y lo que dice de su protección contra copia.
//! - `grabar`: borrar, dar formato, grabar por pistas y verificar.
//! - `sesion`: grabar todo de una vez (SAO y DAO), con `texto` (CD-TEXT) y `cue`
//!   (planos `.cue`).
//! - `aparato`: el disco como `AparatoBloques`, para montar ISO 9660 y UDF.
//!
//! La autenticación de CSS y AACS no está: exige secretos con licencia (I-104).

#![no_std]

extern crate alloc;

mod aparato;
mod cue;
mod grabar;
mod sesion;
mod texto;

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use controlador::espera;
use controlador::familias::almacenamiento::{ClaseFallo, FalloOrden};
use scsi::mmc::{self, Configuracion, DetallePista, Disco, EventoMedio, Pista};
use scsi::sentido::{Sentido, clave};
use scsi::unidad::{PLAZO_CORTO_MS, PLAZO_DATOS_MS, PLAZO_LARGO_MS, fallo_de};
use scsi::{Ejecutor, Resultado, Traslado, cdb, estado};

pub use aparato::DiscoOptico;
pub use cue::{ArchivoCue, Cue, FormatoCue, TramoCue};
pub use grabar::{Formato, Grabacion, TipoPista};
pub use sesion::{MIN_PISTA, PistaEntera, SesionEntera};
pub use texto::{CLASES, Textos, TextosDisco};

/// Bytes de datos de un sector y de uno de audio.
pub const SECTOR: usize = 2048;
pub const SECTOR_AUDIO: usize = 2352;
/// Lo que se pide de una vez: 16 sectores de datos o 13 de audio, que caben en
/// una orden cruda del servicio de discos.
const TANDA: usize = 32 * 1024;

/// El disco que está puesto.
#[derive(Clone, Debug, Default)]
pub struct Medio {
    /// Perfil MMC actual (`mmc::nombre_perfil`).
    pub perfil: u16,
    /// Los que admite la unidad.
    pub perfiles: Vec<u16>,
    /// `None` si no lo dice (los prensados de solo lectura suelen dar poco).
    pub disco: Option<Disco>,
    pub sectores: u64,
}

impl Medio {
    pub fn es_cd(&self) -> bool {
        (0x08..=0x0a).contains(&self.perfil)
    }

    pub fn es_bd(&self) -> bool {
        (0x40..=0x43).contains(&self.perfil)
    }
}

/// Una entrada de una sesión en el índice completo del CD.
#[derive(Clone, Copy, Debug)]
pub struct Sesion {
    pub numero: u8,
    /// Primera pista de la sesión y dónde empieza.
    pub primera_pista: u8,
    pub comienzo: u32,
}

/// Lo que dice el disco de su protección contra copia.
#[derive(Clone, Debug, Default)]
pub struct Proteccion {
    /// El DVD declara CSS o CPPM.
    pub cifrado: bool,
    /// Regiones en que no se reproduce (un bit por región, 1 a 8).
    pub regiones_vetadas: u8,
    /// Regiones que la unidad todavía puede cambiar, si lleva región.
    pub cambios_de_region: Option<u8>,
    /// Regiones que la unidad no reproduce.
    pub unidad_vetadas: Option<u8>,
}

pub struct Optica<E: Ejecutor> {
    ej: E,
}

impl<E: Ejecutor> Optica<E> {
    pub fn nueva(ej: E) -> Optica<E> {
        Optica { ej }
    }

    pub fn ejecutor(&mut self) -> &mut E {
        &mut self.ej
    }

    /// Una orden sin datos que tiene que salir bien.
    fn ordenar(&mut self, que: &str, c: &[u8], plazo_ms: u32) -> Result<(), FalloOrden> {
        let r = self.ej.ejecutar(c, Traslado::Ninguno, plazo_ms)?;
        exigir(que, &r)
    }

    /// Lee la respuesta de una orden; devuelve lo que llegó.
    fn preguntar(&mut self, que: &str, c: &[u8], largo: usize) -> Result<Vec<u8>, FalloOrden> {
        let mut b = vec![0u8; largo];
        let r = self.ej.ejecutar(c, Traslado::Leer(&mut b), PLAZO_CORTO_MS)?;
        exigir(que, &r)?;
        b.truncate(largo.saturating_sub(r.resto as usize));
        Ok(b)
    }

    fn escribir_datos(&mut self, que: &str, c: &[u8], datos: &[u8], plazo_ms: u32) -> Result<(), FalloOrden> {
        let r = self.ej.ejecutar(c, Traslado::Escribir(datos), plazo_ms)?;
        exigir(que, &r)
    }

    /// Espera a que la unidad termine lo que está haciendo (formatear, borrar,
    /// cerrar); `avance` recibe de 0 a 65536 cuando lo dice.
    pub fn esperar_lista(&mut self, plazo_ms: u64, avance: &mut dyn FnMut(u16)) -> Result<(), FalloOrden> {
        let mut pasado = 0;
        loop {
            let r = self.ej.ejecutar(&cdb::prueba_lista(), Traslado::Ninguno, PLAZO_CORTO_MS)?;
            if r.estado == estado::BIEN {
                return Ok(());
            }
            let sigue = Sentido::leer(&r.sentido).filter(|s| s.clave == clave::NO_LISTO || s.clave == clave::ATENCION);
            // ASC 3Ah: no hay disco, no va a cambiar solo.
            match sigue {
                Some(s) if s.asc != 0x3a => {
                    if let Some(a) = s.avance {
                        avance(a);
                    }
                }
                _ => return Err(fallo_de("esperando a la unidad", &r)),
            }
            if pasado >= plazo_ms {
                return Err(FalloOrden::nuevo(ClaseFallo::Plazo, format!("la unidad sigue ocupada tras {} s", plazo_ms / 1000)));
            }
            espera::pausa_ms(500);
            pasado += 500;
        }
    }

    /// El disco puesto y lo que se sabe de él.
    pub fn medio(&mut self) -> Result<Medio, FalloOrden> {
        let b = self.preguntar("GET CONFIGURATION", &mmc::configuracion(false, 0, 1024), 1024)?;
        let c = Configuracion::leer(&b);
        if c.perfil == 0 {
            return Err(FalloOrden::nuevo(ClaseFallo::SinMedio, "la unidad no tiene disco"));
        }
        let disco = self.preguntar("READ DISC INFORMATION", &mmc::informacion_disco(34), 34).ok().and_then(|b| mmc::disco(&b));
        // Un disco en blanco no tiene capacidad que dar.
        let sectores = self
            .preguntar("READ CAPACITY", &cdb::capacidad10(), 8)
            .ok()
            .and_then(|b| scsi::datos::Capacidad::leer10(&b))
            .map_or(0, |c| c.sectores);
        Ok(Medio { perfil: c.perfil, perfiles: c.perfiles, disco, sectores })
    }

    /// Qué pasó con el medio, si la bandeja está abierta y si hay disco.
    pub fn evento(&mut self) -> Result<Option<(EventoMedio, bool, bool)>, FalloOrden> {
        let b = self.preguntar("GET EVENT STATUS", &mmc::eventos_medio(8), 8)?;
        Ok(mmc::evento_medio(&b))
    }

    /// Las pistas del índice; la última entrada es la salida (0xAA).
    pub fn pistas(&mut self) -> Result<Vec<Pista>, FalloOrden> {
        let b = self.preguntar("READ TOC", &mmc::leer_indice(0, 0, 4 + 100 * 8), 4 + 100 * 8)?;
        Ok(mmc::pistas(&b))
    }

    /// Las sesiones del disco, del índice completo (solo CD).
    pub fn sesiones(&mut self) -> Result<Vec<Sesion>, FalloOrden> {
        let b = self.preguntar("READ TOC (completo)", &mmc::leer_indice(2, 1, 4096), 4096)?;
        let mut sesiones: Vec<Sesion> = Vec::new();
        let largo = b.get(..2).map_or(0, |l| usize::from(u16::from_be_bytes([l[0], l[1]])) + 2);
        // Descriptores de 11 bytes: sesión, adr/control, número, punto, …, MSF.
        for d in b.get(4..largo.min(b.len())).unwrap_or(&[]).chunks_exact(11) {
            let (sesion, adr, punto) = (d[0], d[1] >> 4, d[3]);
            if adr != 1 || !(1..=99).contains(&punto) {
                continue;
            }
            let lba = (u32::from(d[8]) * 60 + u32::from(d[9])) * 75 + u32::from(d[10]);
            let comienzo = lba.saturating_sub(150);
            match sesiones.iter_mut().find(|s| s.numero == sesion) {
                Some(s) if punto < s.primera_pista => (s.primera_pista, s.comienzo) = (punto, comienzo),
                Some(_) => {}
                None => sesiones.push(Sesion { numero: sesion, primera_pista: punto, comienzo }),
            }
        }
        sesiones.sort_by_key(|s| s.numero);
        Ok(sesiones)
    }

    /// Dónde empieza la última sesión (lo que hay que leer de un multisesión).
    pub fn ultima_sesion(&mut self) -> Result<u32, FalloOrden> {
        let b = self.preguntar("READ TOC (última sesión)", &mmc::leer_indice(1, 0, 12), 12)?;
        b.get(8..12)
            .map(|l| u32::from_be_bytes([l[0], l[1], l[2], l[3]]))
            .ok_or_else(|| FalloOrden::nuevo(ClaseFallo::Aparato, "el índice de la última sesión vino corto"))
    }

    /// El texto del disco (CD-TEXT), tal cual: paquetes de 18 bytes.
    pub fn texto_cd(&mut self) -> Result<Vec<u8>, FalloOrden> {
        let b = self.preguntar("READ TOC (CD-TEXT)", &mmc::leer_indice(5, 0, 0x7ffe), 0x7ffe)?;
        Ok(b.get(4..).unwrap_or(&[]).to_vec())
    }

    pub fn pista_detalle(&mut self, pista: u32) -> Result<DetallePista, FalloOrden> {
        let b = self.preguntar("READ TRACK INFORMATION", &mmc::informacion_pista(pista, 36), 36)?;
        mmc::detalle_pista(&b).ok_or_else(|| FalloOrden::nuevo(ClaseFallo::Aparato, "la información de la pista vino corta"))
    }

    /// Lee sectores de datos de 2048 bytes; `destino` mide un múltiplo.
    pub fn leer(&mut self, lba: u32, destino: &mut [u8]) -> Result<(), FalloOrden> {
        self.leer_tandas(lba, destino, SECTOR, |lba, n| cdb::leer(u64::from(lba), n, false, false), "leyendo el disco")
    }

    /// Lee sectores de audio (2352 bytes: 588 muestras estéreo de 16 bits).
    pub fn leer_audio(&mut self, lba: u32, destino: &mut [u8]) -> Result<(), FalloOrden> {
        self.leer_tandas(lba, destino, SECTOR_AUDIO, |lba, n| mmc::leer_cd(lba, n, 0x10, 0), "leyendo audio")
    }

    fn leer_tandas(
        &mut self,
        lba: u32,
        destino: &mut [u8],
        sector: usize,
        orden: impl Fn(u32, u32) -> cdb::Cdb,
        que: &str,
    ) -> Result<(), FalloOrden> {
        if destino.len() % sector != 0 {
            return Err(FalloOrden::nuevo(ClaseFallo::Argumento, format!("{}: el búfer no es de sectores de {} bytes", que, sector)));
        }
        let mut lba = lba;
        for tanda in destino.chunks_mut(TANDA / sector * sector) {
            let n = (tanda.len() / sector) as u32;
            let mut intento = 0;
            loop {
                let r = self.ej.ejecutar(&orden(lba, n), Traslado::Leer(tanda), PLAZO_DATOS_MS)?;
                if r.estado == estado::BIEN && r.resto == 0 {
                    break;
                }
                intento += 1;
                let repetir = Sentido::leer(&r.sentido).is_some_and(|s| s.clave == clave::ATENCION);
                if !repetir || intento >= 3 {
                    if r.estado == estado::BIEN {
                        return Err(FalloOrden::nuevo(ClaseFallo::Medio, format!("{}: faltaron {} bytes", que, r.resto)));
                    }
                    return Err(fallo_de(que, &r));
                }
            }
            lba = lba.saturating_add(n);
        }
        Ok(())
    }

    /// Abre la bandeja o expulsa el disco.
    pub fn expulsar(&mut self) -> Result<(), FalloOrden> {
        self.ordenar("permitiendo sacar el disco", &cdb::bloquear_medio(false), PLAZO_CORTO_MS)?;
        self.ordenar("expulsando", &cdb::arrancar(false, true), PLAZO_LARGO_MS)
    }

    /// Cierra la bandeja y arranca el disco.
    pub fn cargar(&mut self) -> Result<(), FalloOrden> {
        self.ordenar("cargando", &cdb::arrancar(true, true), PLAZO_LARGO_MS)
    }

    pub fn bloquear(&mut self, si: bool) -> Result<(), FalloOrden> {
        self.ordenar("bloqueando la bandeja", &cdb::bloquear_medio(si), PLAZO_CORTO_MS)
    }

    /// Para el motor; la próxima lectura lo despierta.
    pub fn detener(&mut self) -> Result<(), FalloOrden> {
        self.ordenar("deteniendo el motor", &cdb::arrancar(false, false), PLAZO_LARGO_MS)
    }

    /// Velocidad de lectura y de grabación en kB/s; `0xffff`, la mayor.
    pub fn velocidad(&mut self, leer: u16, grabar: u16) -> Result<(), FalloOrden> {
        self.ordenar("SET CD SPEED", &mmc::velocidad_cd(leer, grabar), PLAZO_CORTO_MS)
    }

    /// Si el disco declara protección y qué región lleva la unidad. No
    /// autentica ni descifra.
    pub fn proteccion(&mut self) -> Result<Proteccion, FalloOrden> {
        let mut p = Proteccion::default();
        // READ DVD STRUCTURE, formato 1: información de derechos.
        let b = self.preguntar("información de derechos", &mmc::estructura(false, 0, 0, 1, 8), 8)?;
        p.cifrado = b.get(4).is_some_and(|c| *c != 0);
        p.regiones_vetadas = b.get(5).copied().unwrap_or(0);
        // REPORT KEY, formato 8: estado de región de la unidad.
        let orden = [0xa4, 0, 0, 0, 0, 0, 0, 0, 0, 8, 8, 0];
        if let Ok(k) = self.preguntar("estado de región", &orden, 8)
            && k.len() >= 7
        {
            p.cambios_de_region = Some(k[4] & 7);
            p.unidad_vetadas = Some(k[5]);
        }
        Ok(p)
    }

    /// El nombre del disco puesto, para mostrar.
    pub fn describir(&mut self) -> String {
        match self.medio() {
            Ok(m) => format!("{}, {} sectores", mmc::nombre_perfil(m.perfil), m.sectores),
            Err(f) => format!("{}", f),
        }
    }
}

/// Que la orden haya salido bien (o con un error que la unidad corrigió).
fn exigir(que: &str, r: &Resultado) -> Result<(), FalloOrden> {
    let corregido = r.estado == estado::REVISAR && Sentido::leer(&r.sentido).is_some_and(|s| s.clave <= clave::RECUPERADO);
    if r.estado == estado::BIEN || corregido { Ok(()) } else { Err(fallo_de(que, r)) }
}
