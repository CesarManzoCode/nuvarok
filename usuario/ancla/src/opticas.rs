//! Las unidades ópticas, de cinta y los cambiadores: qué hay, montar el disco
//! que ponen y entregar la conexión con una.
//!
//! Montar un disco óptico lee de él, y eso tarda: lo hace un hilo aparte, con sus
//! propias conexiones, para no detener al ancla.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use archivos::discos::Origen;
use archivos::{Cliente as Archivos, OpcionesMontar};
use biblioteca::interfaz::{PLAZO_INFINITO, senales};
use biblioteca::{Canal, Error, eprintln, hilo};
use comun::archivos::Credencial;
use disco::{InfoDisco, TipoUnidad, tipo_disco};
use entorno::ancla::{Unidad, clase_unidad};
use entorno::llamar::{Fallo, R};

use crate::llave::de_archivos;

/// Donde aparece cada disco óptico, en un directorio con su nombre.
const RAIZ: &str = "/discos";
const PILA: usize = 128 * 1024;
const LARGO_NOMBRE: usize = 64;
/// El tipo de aparato SCSI de un cambiador.
const CAMBIADOR: u8 = 0x08;

fn sin_servicio() -> Fallo {
    Fallo::nuevo(Error::NoEncontrado, "no hay conexión con el servicio de discos")
}

fn de_disco(e: Error, que: &str) -> Fallo {
    Fallo::nuevo(e, format!("{}: {} ({:?})", que, e.nombre(), e))
}

/// Los montajes de esa unidad: su número y su punto.
fn montajes_de(archivos: &Archivos, unidad: u32) -> R<Vec<(u32, String)>> {
    let todos = archivos.montajes().map_err(|e| de_archivos(e, "listar los montajes"))?;
    let suyo = |o: Option<archivos::discos::Tramo>| o.is_some_and(|t| t.origen == Origen::Interno(unidad));
    Ok(todos.into_iter().filter(|m| suyo(m.disco)).map(|m| (m.id, m.punto)).collect())
}

pub fn unidades(internos: Option<&disco::Cliente>, archivos: &Archivos) -> R<Vec<Unidad>> {
    let Some(c) = internos else { return Ok(Vec::new()) };
    let mut lista = Vec::new();
    for d in c.listar().map_err(|e| de_disco(e, "listar las unidades"))? {
        let clase = match d.tipo {
            tipo_disco::ATAPI => clase_unidad::OPTICA,
            tipo_disco::OTRO => match c.detalle(d.indice).map(|i| i.tipo) {
                Ok(TipoUnidad::Cinta) => clase_unidad::CINTA,
                Ok(TipoUnidad::Otra(CAMBIADOR)) => clase_unidad::CAMBIADOR,
                _ => clase_unidad::OTRA,
            },
            _ => continue,
        };
        lista.push(Unidad {
            id: d.indice,
            clase,
            nombre: String::from(d.modelo().trim()),
            con_medio: !d.tiene(disco::bandera::SIN_MEDIO),
            bytes: d.bytes(),
            punto: montajes_de(archivos, d.indice)?.into_iter().next().map(|m| m.1).unwrap_or_default(),
        });
    }
    Ok(lista)
}

/// La conexión con una unidad y lo que la mantiene viva. Los discos no se dan
/// así: lo que los protege vale para lo que pasa por el ancla.
pub fn entregar(internos: Option<&disco::Cliente>, archivos: &Archivos, id: u32, entera: bool, desmontar: bool) -> R<(Canal, Canal)> {
    let c = internos.ok_or_else(sin_servicio)?;
    let lista = c.listar().map_err(|e| de_disco(e, "listar las unidades"))?;
    let d = lista.iter().find(|d| d.indice == id).ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, format!("no hay una unidad {}", id)))?;
    if d.tipo == tipo_disco::ATA {
        return Err(Fallo::nuevo(Error::ArgumentoInvalido, format!("{} es un disco, no una unidad óptica ni de cinta", id)));
    }
    if !entera && d.tipo != tipo_disco::ATAPI {
        return Err(Fallo::nuevo(Error::SinDerechos, "de una cinta o un cambiador solo se da la conexión entera"));
    }
    if desmontar {
        for (montaje, punto) in montajes_de(archivos, id)? {
            archivos.desmontar_id(montaje, false).map_err(|e| de_archivos(e, &format!("desmontar «{}»", punto)))?;
            quitar_punto(archivos, &punto);
        }
    }
    c.conectar_unidad(id, entera).map_err(|e| de_disco(e, "conectar con la unidad"))
}

/// Un punto que ya no se usa. Si no está vacío se queda.
fn quitar_punto(archivos: &Archivos, punto: &str) {
    if punto.strip_prefix(RAIZ).is_some_and(|r| r.starts_with('/')) {
        let _ = archivos.quitar_directorio(punto);
    }
}

/// Empieza a montar los discos ópticos que haya y los que vayan poniendo.
pub fn vigilar(internos: Option<&disco::Cliente>, archivos: &Archivos) {
    let Some(c) = internos else { return };
    let conexiones = || -> Result<Vigia, String> {
        let disco = c.conectar(false).map_err(|e| format!("conectar con disco: {:?}", e))?;
        let avisos = disco.suscribir().map_err(|e| format!("suscribirse a disco: {:?}", e))?;
        let archivos = archivos.crear_conexion(&Credencial::dueno_de_la_maquina(0, 0), 0).map_err(|e| format!("conectar con archivos: {}", e))?;
        Ok(Vigia { disco, avisos, archivos, vistos: Vec::new() })
    };
    let puesto = conexiones().and_then(|v| hilo::crear("ancla-opticas", PILA, Box::new(move || v.atender())).map_err(|e| format!("crear el hilo: {:?}", e)));
    match puesto {
        Ok(h) => h.desprender(),
        Err(e) => eprintln!("ancla: los discos ópticos no se montarán solos: {}", e),
    }
}

struct Vigia {
    disco: disco::Cliente,
    avisos: Canal,
    archivos: Archivos,
    /// Las unidades cuyo disco ya se intentó montar: no se insiste hasta que lo
    /// cambien.
    vistos: Vec<u32>,
}

impl Vigia {
    fn atender(mut self) -> i64 {
        loop {
            // Antes de mirar, para no perder lo que cambie mientras.
            loop {
                match self.avisos.leer() {
                    Ok(_) => {}
                    Err(Error::DebeEsperar) => break,
                    Err(_) => return 0,
                }
            }
            if let Err(e) = self.repasar() {
                eprintln!("ancla: discos ópticos: {}", e);
            }
            if self.avisos.esperar(senales::LEGIBLE | senales::PAR_CERRADO, PLAZO_INFINITO).is_err() {
                return 0;
            }
        }
    }

    fn repasar(&mut self) -> Result<(), String> {
        let lista = self.disco.listar().map_err(|e| format!("disco no dio sus unidades: {:?}", e))?;
        let con_datos: Vec<&InfoDisco> = lista.iter().filter(|d| d.tipo == tipo_disco::ATAPI && d.sectores != 0).collect();
        let montajes = self.archivos.montajes().map_err(|e| format!("archivos no dio los montajes: {}", e))?;
        self.vistos.retain(|u| con_datos.iter().any(|d| d.indice == *u));
        for m in &montajes {
            let Some(t) = m.disco else { continue };
            let Origen::Interno(i) = t.origen else { continue };
            // Los discos que no son ópticos no son cosa de este hilo.
            if lista.iter().any(|d| d.indice == i && d.tipo != tipo_disco::ATAPI) || !m.punto.starts_with(RAIZ) {
                continue;
            }
            if con_datos.iter().any(|d| d.indice == i && d.sectores == t.cantidad) {
                continue;
            }
            self.vistos.retain(|u| *u != i);
            match self.archivos.desmontar_id(m.id, true) {
                Ok(()) => quitar_punto(&self.archivos, &m.punto),
                Err(e) => eprintln!("ancla: sacaron el disco de «{}» y no se pudo desmontar: {}", m.punto, e),
            }
        }
        for d in con_datos {
            if self.vistos.contains(&d.indice) {
                continue;
            }
            self.vistos.push(d.indice);
            if montajes.iter().any(|m| m.disco.is_some_and(|t| t.origen == Origen::Interno(d.indice) && t.cantidad == d.sectores)) {
                continue;
            }
            // Un CD de audio o uno en blanco no se monta: se dice y ya.
            if let Err(e) = self.montar(d) {
                eprintln!("ancla: el disco de la unidad {} «{}» no se montó: {}", d.indice, d.modelo().trim(), e);
            }
        }
        Ok(())
    }

    fn montar(&self, d: &InfoDisco) -> Result<(), String> {
        let mut optica = self.disco.optica(d.indice);
        // Solo los CD y pocos más tienen sesiones que decir.
        let sesion = optica.ultima_sesion().unwrap_or(0);
        let sesion = if u64::from(sesion) < d.sectores { sesion } else { 0 };
        let nombre = self.nombre(d, sesion);
        // Falla si ya está; si es por otra cosa, lo dirá el siguiente.
        let _ = self.archivos.crear_directorio(RAIZ, 0o755);
        let ocupados = self.archivos.montajes().map_err(|e| format!("{}", e))?;
        let mut punto = format!("{}/{}", RAIZ, nombre);
        let mut n = 2;
        while ocupados.iter().any(|m| m.punto == punto) {
            punto = format!("{}/{}-{}", RAIZ, nombre, n);
            n += 1;
        }
        if self.archivos.atributos(&punto).is_err() {
            self.archivos.crear_directorio(&punto, 0o755).map_err(|e| format!("crear «{}»: {}", punto, e))?;
        }
        let canal = self.disco.conectar_canal(true).map_err(|e| format!("conectar con disco: {:?}", e))?;
        let opciones = OpcionesMontar { solo_lectura: true, tamano_bloque: d.tamano_sector, sesion, ..OpcionesMontar::default() };
        let origen = Origen::Interno(d.indice);
        match self.archivos.montar_disco(&punto, &canal, origen, d.tamano_sector, 0, d.sectores, "", &opciones) {
            Ok(_) => Ok(()),
            Err(e) => {
                quitar_punto(&self.archivos, &punto);
                Err(format!("{}", e))
            }
        }
    }

    /// El nombre del volumen, del descriptor ISO 9660 que traen casi todos (los
    /// UDF también, salvo los grabados por paquetes), o el número de la unidad.
    fn nombre(&self, d: &InfoDisco, sesion: u32) -> String {
        let mut b = alloc::vec![0u8; d.tamano_sector.max(2048) as usize];
        let lba = (u64::from(sesion) + 16) * 2048 / u64::from(d.tamano_sector.max(1));
        let leido = self.disco.leer(disco::Objetivo::disco(d.indice), lba, &mut b);
        let hay = leido.is_ok() && b.get(1..6) == Some(b"CD001".as_slice());
        let crudo = if hay { String::from_utf8_lossy(b.get(40..72).unwrap_or(&[])).into_owned() } else { String::new() };
        let limpio: String = crudo.chars().map(|c| if c == '/' || c.is_control() || c == '\u{fffd}' { ' ' } else { c }).take(LARGO_NOMBRE).collect();
        match limpio.trim() {
            "" | "." | ".." => format!("optica-{}", d.indice),
            t => String::from(t),
        }
    }
}
