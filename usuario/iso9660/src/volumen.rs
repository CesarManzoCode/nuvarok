//! El volumen montado. Un nodo es la posición en bytes de su registro; el de un
//! directorio es la de su registro «.», que es el principio de sus datos.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use comun::archivos::{
    Aparato, Atributos, Cambios, Capacidades, Desenlace, EntradaDirectorio, ErrorArchivos, Etiqueta, InfoVolumen, LecturaDirectorio,
    Nodo, NodoNuevo, OpcionesMontaje, Permisos, SistemaArchivos, Tiempo, TipoNodo,
};
use comun::bloques::AparatoBloques;

use crate::registro::{HAY_MAS_TROZOS, OCULTO_EXISTENCIA, Registro, RockRidge, par32};

type R<T> = Result<T, ErrorArchivos>;

const SECTOR: u64 = 2048;
/// El primer descriptor de volumen.
const PRIMER_DESCRIPTOR: u64 = 16;
/// Un directorio más grande que esto no es creíble.
const MAX_DIRECTORIO: u64 = 32 * 1024 * 1024;
const MAX_CONTINUACIONES: usize = 32;

fn corrupto(texto: &'static str, numero: u64) -> ErrorArchivos {
    ErrorArchivos::Corrupto { texto, numero }
}

/// Lee bytes en cualquier posición de un aparato de cualquier tamaño de bloque.
fn leer_en<B: AparatoBloques>(aparato: &mut B, mut posicion: u64, mut destino: &mut [u8]) -> R<()> {
    let tamano = aparato.tamano_bloque();
    let mut suelto = Vec::new();
    while !destino.is_empty() {
        let bloque = posicion / tamano as u64;
        let dentro = (posicion % tamano as u64) as usize;
        let n = if dentro == 0 && destino.len() >= tamano {
            let n = destino.len() - destino.len() % tamano;
            aparato.leer(bloque, &mut destino[..n]).map_err(ErrorArchivos::Bloques)?;
            n
        } else {
            suelto.resize(tamano, 0);
            aparato.leer(bloque, &mut suelto).map_err(ErrorArchivos::Bloques)?;
            let n = destino.len().min(tamano - dentro);
            destino[..n].copy_from_slice(&suelto[dentro..dentro + n]);
            n
        };
        destino = &mut destino[n..];
        posicion = posicion.checked_add(n as u64).ok_or_else(|| corrupto("posición fuera de rango", posicion))?;
    }
    Ok(())
}

/// De dónde salen los nombres.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Nombres {
    Norma,
    Joliet,
    /// Con los bytes a saltar al principio de cada zona de uso del sistema.
    RockRidge(usize),
}

pub struct Volumen<B: AparatoBloques> {
    aparato: B,
    nombres: Nombres,
    bloque: u64,
    bloques: u64,
    raiz: Nodo,
    etiqueta: Etiqueta,
}

/// Los descriptores que interesan.
struct Descriptores {
    primario: Vec<u8>,
    joliet: Option<Vec<u8>>,
}

fn descriptores<B: AparatoBloques>(aparato: &mut B, sesion: u64) -> R<Descriptores> {
    let mut primario = None;
    let mut joliet = None;
    for n in 0..64 {
        let mut d = vec![0u8; SECTOR as usize];
        leer_en(aparato, (sesion + PRIMER_DESCRIPTOR + n) * SECTOR, &mut d)?;
        if &d[1..6] != b"CD001" {
            break;
        }
        match d[0] {
            1 if primario.is_none() => primario = Some(d),
            // Joliet: un suplementario con las secuencias de UCS-2 (%/@, %/C, %/E).
            2 if d[88] == b'%' && d[89] == b'/' && matches!(d[90], b'@' | b'C' | b'E') => joliet = Some(d),
            255 => break,
            _ => {}
        }
    }
    let primario = primario.ok_or_else(|| corrupto("no hay descriptor primario ISO 9660", sesion + PRIMER_DESCRIPTOR))?;
    Ok(Descriptores { primario, joliet })
}

pub fn reconocer<B: AparatoBloques>(aparato: &mut B) -> bool {
    reconocer_sesion(aparato, 0)
}

/// Como `reconocer`, en la sesión que empieza en ese sector.
pub fn reconocer_sesion<B: AparatoBloques>(aparato: &mut B, sesion: u32) -> bool {
    descriptores(aparato, u64::from(sesion)).is_ok()
}

pub fn montar<B: AparatoBloques>(aparato: B, opciones: OpcionesMontaje) -> R<Volumen<B>> {
    montar_sesion(aparato, opciones, u64::from(opciones.sesion))
}

/// En un disco multisesión el volumen vigente es el de la última: `sesion` es su
/// primer sector. Las direcciones del volumen son del disco entero.
pub fn montar_sesion<B: AparatoBloques>(mut aparato: B, _opciones: OpcionesMontaje, sesion: u64) -> R<Volumen<B>> {
    let d = descriptores(&mut aparato, sesion)?;
    let bloque = u64::from(u16::from_le_bytes([d.primario[128], d.primario[129]]));
    if !matches!(bloque, 512 | 1024 | 2048) {
        return Err(corrupto("tamaño de bloque lógico no válido", bloque));
    }
    let bloques = u64::from(par32(&d.primario, 80));
    let etiqueta: Vec<u8> = d.primario[40..72].to_vec();
    let fin = etiqueta.iter().rposition(|c| *c != b' ' && *c != 0).map_or(0, |i| i + 1);
    let raiz_de = |d: &[u8]| Registro::leer(&d[156..190]).ok_or_else(|| corrupto("el registro de la raíz no vale", 156));
    let primaria = raiz_de(&d.primario)?;
    let mut v = Volumen {
        aparato,
        nombres: Nombres::Norma,
        bloque,
        bloques,
        raiz: primaria.bloque * bloque,
        etiqueta: Etiqueta::nueva(&etiqueta[..fin]),
    };
    // Rock Ridge se anuncia con «SP» en el registro «.» de la raíz.
    let punto = v.registro_en(v.raiz)?;
    match punto.uso.get(..7) {
        Some([b'S', b'P', 7, 1, 0xbe, 0xef, salto]) => v.nombres = Nombres::RockRidge(usize::from(*salto)),
        _ => {
            if let Some(j) = &d.joliet {
                v.nombres = Nombres::Joliet;
                v.raiz = raiz_de(j)?.bloque * bloque;
            }
        }
    }
    Ok(v)
}

impl<B: AparatoBloques> Volumen<B> {
    pub fn en_aparato(self) -> B {
        self.aparato
    }

    fn registro_en(&mut self, posicion: u64) -> R<Registro> {
        // Un registro no cruza de sector.
        let dentro = (posicion % SECTOR) as usize;
        let mut b = vec![0u8; SECTOR as usize - dentro];
        leer_en(&mut self.aparato, posicion, &mut b)?;
        Registro::leer(&b).ok_or(ErrorArchivos::NodoInvalido)
    }

    fn rock(&mut self, r: &Registro) -> R<RockRidge> {
        let mut rr = RockRidge::default();
        let Nombres::RockRidge(salto) = self.nombres else { return Ok(rr) };
        // El «.» de la raíz empieza por la propia «SP», sin salto.
        let salto = if r.uso.starts_with(b"SP") { 0 } else { salto };
        let mut sigue = rr.sumar(r.uso.get(salto..).unwrap_or(&[]));
        for _ in 0..MAX_CONTINUACIONES {
            let Some(c) = sigue else { break };
            if u64::from(c.largo) > 64 * 1024 {
                return Err(corrupto("continuación de Rock Ridge demasiado larga", u64::from(c.largo)));
            }
            let mut b = vec![0u8; c.largo as usize];
            leer_en(&mut self.aparato, u64::from(c.bloque) * self.bloque + u64::from(c.desplazamiento), &mut b)?;
            sigue = rr.sumar(&b);
        }
        Ok(rr)
    }

    /// Los registros de un directorio con su desplazamiento dentro de él.
    fn listar(&mut self, directorio: Nodo) -> R<Vec<(u64, Registro)>> {
        let punto = self.registro_en(directorio)?;
        if !punto.es_directorio() {
            return Err(ErrorArchivos::NoEsDirectorio);
        }
        if punto.tamano > MAX_DIRECTORIO {
            return Err(corrupto("directorio demasiado grande", punto.tamano));
        }
        let mut datos = vec![0u8; punto.tamano as usize];
        leer_en(&mut self.aparato, punto.bloque * self.bloque, &mut datos)?;
        let mut lista = Vec::new();
        let mut d = 0;
        while d < datos.len() {
            if datos[d] == 0 {
                // Lo que sobra del sector.
                d = (d / SECTOR as usize + 1) * SECTOR as usize;
                continue;
            }
            let r = Registro::leer(&datos[d..]).ok_or_else(|| corrupto("registro de directorio no válido", directorio))?;
            let largo = r.largo;
            lista.push((d as u64, r));
            d += largo;
        }
        Ok(lista)
    }

    /// El nombre con que se muestra un registro.
    fn nombre_de(&self, r: &Registro, rr: &RockRidge) -> Vec<u8> {
        if !rr.nombre.is_empty() {
            return rr.nombre.clone();
        }
        let mut n = if self.nombres == Nombres::Joliet {
            let unidades = r.nombre.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]]));
            let t: String = char::decode_utf16(unidades).map(|c| c.unwrap_or('\u{fffd}')).collect();
            t.into_bytes()
        } else {
            r.nombre.clone()
        };
        // La norma agrega «;versión» y, sin extensión, un punto al final.
        if !r.es_directorio() {
            if let Some(i) = n.iter().rposition(|c| *c == b';') {
                n.truncate(i);
            }
            if self.nombres == Nombres::Norma && n.last() == Some(&b'.') {
                n.pop();
            }
        }
        for c in &mut n {
            if *c == b'/' || *c == 0 {
                *c = b'_';
            }
        }
        n
    }

    /// Las entradas visibles: (desplazamiento, nodo, registro, Rock Ridge, nombre).
    fn entradas(&mut self, directorio: Nodo) -> R<Vec<(u64, Nodo, Registro, RockRidge, Vec<u8>)>> {
        let lista = self.listar(directorio)?;
        let base = self.registro_en(directorio)?.bloque * self.bloque;
        let mut salida = Vec::new();
        let mut trozo_anterior = false;
        for (d, r) in lista.into_iter().skip(2) {
            // Los trozos siguientes de un archivo partido no son entradas.
            let es_continuacion = trozo_anterior;
            trozo_anterior = r.banderas & HAY_MAS_TROZOS != 0;
            if es_continuacion || r.banderas & OCULTO_EXISTENCIA != 0 {
                continue;
            }
            let rr = self.rock(&r)?;
            if rr.reubicado {
                continue;
            }
            let nodo = match rr.hijo {
                Some(b) => u64::from(b) * self.bloque,
                None if r.es_directorio() => r.bloque * self.bloque,
                None => base + d,
            };
            let nombre = self.nombre_de(&r, &rr);
            salida.push((d, nodo, r, rr, nombre));
        }
        Ok(salida)
    }

    /// Los trozos de un archivo: (byte donde empieza, largo).
    fn trozos(&mut self, nodo: Nodo, primero: &Registro) -> R<Vec<(u64, u64)>> {
        let mut trozos = vec![(primero.bloque * self.bloque, primero.tamano)];
        let (mut r, mut posicion) = (primero.clone(), nodo);
        while r.banderas & HAY_MAS_TROZOS != 0 {
            posicion += r.largo as u64;
            // El siguiente puede haber pasado al otro sector.
            r = match self.registro_en(posicion) {
                Ok(s) => s,
                Err(e @ ErrorArchivos::Bloques(_)) => return Err(e),
                Err(_) => {
                    posicion = (posicion / SECTOR + 1) * SECTOR;
                    self.registro_en(posicion)?
                }
            };
            if trozos.len() >= 4096 {
                return Err(corrupto("archivo en demasiados trozos", nodo));
            }
            trozos.push((r.bloque * self.bloque, r.tamano));
        }
        Ok(trozos)
    }

    fn tipo_de(&self, r: &Registro, rr: &RockRidge) -> TipoNodo {
        match rr.modo.map(|m| m & 0o170_000) {
            Some(0o040_000) => TipoNodo::Directorio,
            Some(0o120_000) => TipoNodo::EnlaceSimbolico,
            Some(0o060_000) => TipoNodo::AparatoBloques,
            Some(0o020_000) => TipoNodo::AparatoCaracteres,
            Some(0o010_000) => TipoNodo::Tuberia,
            Some(0o140_000) => TipoNodo::Enchufe,
            _ if r.es_directorio() || rr.hijo.is_some() => TipoNodo::Directorio,
            _ => TipoNodo::Archivo,
        }
    }
}

impl<B: AparatoBloques> SistemaArchivos for Volumen<B> {
    fn raiz(&self) -> Nodo {
        self.raiz
    }

    fn capacidades(&self) -> Capacidades {
        let mut c = 0;
        if matches!(self.nombres, Nombres::RockRidge(_)) {
            c |= Capacidades::ENLACES_SIMBOLICOS.0
                | Capacidades::PERMISOS.0
                | Capacidades::DUENOS.0
                | Capacidades::APARATOS.0
                | Capacidades::MAYUSCULAS.0
                | Capacidades::TUBERIAS.0
                | Capacidades::ENCHUFES.0;
        }
        Capacidades(c | Capacidades::PRESERVA_MAYUSCULAS.0)
    }

    fn info_volumen(&mut self) -> R<InfoVolumen> {
        Ok(InfoVolumen {
            formato: match self.nombres {
                Nombres::Norma => "iso9660",
                Nombres::Joliet => "iso9660 (Joliet)",
                Nombres::RockRidge(_) => "iso9660 (Rock Ridge)",
            },
            tamano_bloque: self.bloque as u32,
            bloques_totales: self.bloques,
            bloques_libres: 0,
            bloques_disponibles: 0,
            nodos_totales: 0,
            nodos_libres: 0,
            nombre_maximo: 255,
            tamano_maximo_archivo: self.bloques.saturating_mul(self.bloque),
            solo_lectura: true,
            identificador: None,
            etiqueta: Some(self.etiqueta),
        })
    }

    fn solo_lectura(&self) -> bool {
        true
    }

    fn poner_hora(&mut self, _ahora: Tiempo) {}

    fn vaciar(&mut self) -> R<()> {
        Ok(())
    }

    fn buscar(&mut self, directorio: Nodo, nombre: &[u8]) -> R<Nodo> {
        let punto = self.registro_en(directorio)?;
        if !punto.es_directorio() {
            return Err(ErrorArchivos::NoEsDirectorio);
        }
        if nombre == b"." {
            return Ok(directorio);
        }
        if nombre == b".." {
            if directorio == self.raiz {
                return Ok(directorio);
            }
            // El segundo registro es «..»; si el directorio se reubicó, su `PL`
            // dice el padre verdadero.
            let dos = self.registro_en(punto.bloque * self.bloque + punto.largo as u64)?;
            let bloque = self.rock(&dos)?.padre.map_or(dos.bloque, u64::from);
            return Ok(bloque * self.bloque);
        }
        let exacto = matches!(self.nombres, Nombres::RockRidge(_));
        self.entradas(directorio)?
            .into_iter()
            .find(|e| if exacto { e.4 == nombre } else { e.4.eq_ignore_ascii_case(nombre) })
            .map(|e| e.1)
            .ok_or(ErrorArchivos::NoExiste)
    }

    fn atributos(&mut self, nodo: Nodo) -> R<Atributos> {
        let r = self.registro_en(nodo)?;
        let rr = self.rock(&r)?;
        let tipo = self.tipo_de(&r, &rr);
        let tamano = match tipo {
            TipoNodo::EnlaceSimbolico => rr.simbolico.len() as u64,
            TipoNodo::Archivo => self.trozos(nodo, &r)?.iter().fold(0u64, |n, t| n.saturating_add(t.1)),
            _ => r.tamano,
        };
        let de_norma = if tipo == TipoNodo::Directorio { 0o555 } else { 0o444 };
        let aparato = matches!(tipo, TipoNodo::AparatoBloques | TipoNodo::AparatoCaracteres)
            .then_some(rr.aparato)
            .flatten()
            // Con los 64 bits de `dev_t` repartidos en dos: alto y bajo.
            .map(|(alto, bajo)| {
                if alto == 0 && bajo > 0xff {
                    Aparato { mayor: (bajo >> 8) & 0xfff, menor: (bajo & 0xff) | ((bajo >> 12) & 0xfff_00) }
                } else {
                    Aparato { mayor: alto, menor: bajo }
                }
            });
        let modificacion = rr.modificacion.unwrap_or(r.fecha);
        Ok(Atributos {
            nodo,
            tipo,
            permisos: Permisos::desde_bits((rr.modo.unwrap_or(de_norma) & 0o7777) as u16),
            dueno: rr.dueno,
            grupo: rr.grupo,
            tamano,
            enlaces: if rr.modo.is_some() { rr.enlaces.max(1) } else if tipo == TipoNodo::Directorio { 2 } else { 1 },
            bloques: tamano.div_ceil(512),
            aparato,
            acceso: rr.acceso.unwrap_or(modificacion),
            modificacion,
            cambio: rr.cambio.unwrap_or(modificacion),
            creacion: rr.creacion.unwrap_or(r.fecha),
        })
    }

    fn leer_simbolico(&mut self, nodo: Nodo, destino: &mut [u8]) -> R<usize> {
        let r = self.registro_en(nodo)?;
        let rr = self.rock(&r)?;
        if rr.simbolico.is_empty() {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        let n = destino.len().min(rr.simbolico.len());
        destino[..n].copy_from_slice(&rr.simbolico[..n]);
        Ok(n)
    }

    /// Posiciones: 0 es «.», 1 es «..» y el resto, 2 más el desplazamiento.
    fn leer_directorio(
        &mut self,
        directorio: Nodo,
        posicion: u64,
        entrega: &mut dyn FnMut(EntradaDirectorio<'_>) -> bool,
    ) -> R<LecturaDirectorio> {
        let padre = self.buscar(directorio, b"..")?;
        let mut entregadas = 0;
        for (lugar, nodo, nombre) in [(0, directorio, &b"."[..]), (1, padre, &b".."[..])] {
            if posicion > lugar {
                continue;
            }
            if !entrega(EntradaDirectorio { nodo, tipo: TipoNodo::Directorio, nombre }) {
                return Ok(LecturaDirectorio { siguiente: lugar, termino: false, entregadas });
            }
            entregadas += 1;
        }
        let mut fin = 2;
        for (d, nodo, r, rr, nombre) in self.entradas(directorio)? {
            let lugar = 2 + d;
            fin = lugar + 1;
            if lugar < posicion {
                continue;
            }
            let tipo = self.tipo_de(&r, &rr);
            if !entrega(EntradaDirectorio { nodo, tipo, nombre: &nombre }) {
                return Ok(LecturaDirectorio { siguiente: lugar, termino: false, entregadas });
            }
            entregadas += 1;
        }
        Ok(LecturaDirectorio { siguiente: fin.max(posicion), termino: true, entregadas })
    }

    fn leer(&mut self, nodo: Nodo, posicion: u64, destino: &mut [u8]) -> R<usize> {
        let r = self.registro_en(nodo)?;
        if r.es_directorio() {
            return Err(ErrorArchivos::EsDirectorio);
        }
        // Intercalado y zisofs no se leen.
        if r.intercalado || self.rock(&r)?.comprimido {
            return Err(ErrorArchivos::NoSoportado);
        }
        let (mut antes, mut hecho) = (0u64, 0);
        for (comienzo, largo) in self.trozos(nodo, &r)? {
            let donde = posicion.saturating_add(hecho as u64);
            let fin = antes.saturating_add(largo);
            if hecho < destino.len() && donde < fin {
                let dentro = donde - antes;
                let n = (destino.len() - hecho).min(usize::try_from(largo - dentro).unwrap_or(usize::MAX));
                leer_en(&mut self.aparato, comienzo + dentro, &mut destino[hecho..hecho + n])?;
                hecho += n;
            }
            antes = fin;
        }
        Ok(hecho)
    }

    fn escribir(&mut self, _nodo: Nodo, _posicion: u64, _origen: &[u8]) -> R<usize> {
        Err(ErrorArchivos::SoloLectura)
    }

    fn truncar(&mut self, _nodo: Nodo, _tamano: u64) -> R<()> {
        Err(ErrorArchivos::SoloLectura)
    }

    fn cambiar_atributos(&mut self, _nodo: Nodo, _cambios: &Cambios) -> R<Atributos> {
        Err(ErrorArchivos::SoloLectura)
    }

    fn crear(&mut self, _directorio: Nodo, _nombre: &[u8], _nuevo: &NodoNuevo) -> R<Nodo> {
        Err(ErrorArchivos::SoloLectura)
    }

    fn crear_simbolico(&mut self, _directorio: Nodo, _nombre: &[u8], _destino: &[u8], _dueno: u32, _grupo: u32) -> R<Nodo> {
        Err(ErrorArchivos::SoloLectura)
    }

    fn enlazar(&mut self, _directorio: Nodo, _nombre: &[u8], _nodo: Nodo) -> R<()> {
        Err(ErrorArchivos::SoloLectura)
    }

    fn desenlazar(&mut self, _directorio: Nodo, _nombre: &[u8]) -> R<Desenlace> {
        Err(ErrorArchivos::SoloLectura)
    }

    fn quitar_directorio(&mut self, _directorio: Nodo, _nombre: &[u8]) -> R<Desenlace> {
        Err(ErrorArchivos::SoloLectura)
    }

    fn renombrar(&mut self, _origen: Nodo, _nombre: &[u8], _destino: Nodo, _nuevo: &[u8]) -> R<Option<Desenlace>> {
        Err(ErrorArchivos::SoloLectura)
    }

    fn liberar(&mut self, _nodo: Nodo) -> R<()> {
        Err(ErrorArchivos::SoloLectura)
    }
}

