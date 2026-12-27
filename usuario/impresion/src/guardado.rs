//! Lo que se recuerda entre arranques, en `/sistema/impresion`: los equipos
//! agregados, lo ajustado a cada uno (opciones, lenguaje, huella, usuario y clave),
//! la predeterminada y los trabajos sin imprimir. Todo va cifrado con
//! ChaCha20-Poly1305, con la clave aparte en `llave`, que solo lee el dueño (como
//! las redes de `wifi`). Se escribe el archivo nuevo entero y después se cambia de
//! nombre: un corte deja uno o el otro.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use archivos::Cliente as Archivos;
use archivos::protocolo::abrir;
use biblioteca as nv;
use comun::archivos::ErrorArchivos;
use entorno::codec::{Escritor, Lector};
use impresion_formatos::{Calidad, Duplex, Lenguaje, Opciones, Pagina, Papel, Pixel};

use crate::autenticar::Credencial;
use crate::documento::Documento;
use crate::trabajos::Formato;

const DIRECTORIO: &str = "/sistema/impresion";
const COLA: &str = "/sistema/impresion/cola";
/// Su presencia dice que hay algo que recordar: `sistema` la mira al arrancar.
pub const ESTADO: &str = "/sistema/impresion/estado";
const ESTADO_NUEVO: &str = "/sistema/impresion/estado.nuevo";
const LLAVE: &str = "/sistema/impresion/llave";
const MAGIA: &[u8; 8] = b"NVIMPR\0\x01";
const MAGIA_TRABAJO: &[u8; 8] = b"NVTRAB\0\x01";
/// Un documento se sella de a tanto, para no tenerlo dos veces en memoria.
const BLOQUE: usize = 1 << 20;
const MAX_RECUERDOS: usize = 256;
const MAX_TRABAJOS: usize = 256;

/// Lo que se recuerda de un equipo.
#[derive(Clone, Default)]
pub struct Recuerdo {
    /// Lo que identifica al equipo entre arranques.
    pub equipo: String,
    pub nombre: String,
    /// La dirección de uno agregado a mano.
    pub direccion: Option<String>,
    pub escaner: bool,
    pub huella: Option<[u8; 32]>,
    pub lenguaje: Option<Lenguaje>,
    pub opciones: Option<Opciones>,
    pub credencial: Option<Credencial>,
}

pub struct TrabajoGuardado {
    pub id: u32,
    pub impresora: String,
    pub titulo: String,
    pub formato: Formato,
    pub opciones: Opciones,
}

#[derive(Default)]
pub struct Guardado {
    pub recuerdos: Vec<Recuerdo>,
    pub predeterminada: Option<String>,
    /// El número del último trabajo.
    pub siguiente: u32,
    pub trabajos: Vec<TrabajoGuardado>,
}

fn poner_opciones(e: &mut Escritor, o: &Opciones) {
    e.texto(o.papel.nombre()).u32(u32::from(o.color));
    e.u32(match o.duplex {
        Duplex::Una => 0,
        Duplex::BordeLargo => 1,
        Duplex::BordeCorto => 2,
    });
    e.u32(match o.calidad {
        Calidad::Borrador => 0,
        Calidad::Normal => 1,
        Calidad::Alta => 2,
    });
    e.u32(u32::from(o.copias));
}

fn leer_opciones(l: &mut Lector<'_>) -> Result<Opciones, nv::Error> {
    let mut o = Opciones::default();
    let papel = l.texto()?;
    o.papel = Papel::de_nombre(&papel).unwrap_or(o.papel);
    o.color = l.u32()? != 0;
    o.duplex = match l.u32()? {
        1 => Duplex::BordeLargo,
        2 => Duplex::BordeCorto,
        _ => Duplex::Una,
    };
    o.calidad = match l.u32()? {
        0 => Calidad::Borrador,
        2 => Calidad::Alta,
        _ => Calidad::Normal,
    };
    o.copias = l.u32()?.clamp(1, 999) as u16;
    Ok(o)
}

fn poner_formato(e: &mut Escritor, f: &Formato) {
    match f {
        Formato::Auto => {
            e.u32(0);
        }
        Formato::Tipo(t) => {
            e.u32(1).texto(t);
        }
        Formato::Texto => {
            e.u32(2);
        }
        Formato::Crudo => {
            e.u32(3);
        }
        Formato::Pixeles(p) => {
            e.u32(4).u32(p.ancho).u32(p.alto).u32(p.ppp).u32(u32::from(p.pixel == Pixel::Gris8));
        }
    }
}

fn leer_formato(l: &mut Lector<'_>) -> Result<Formato, nv::Error> {
    Ok(match l.u32()? {
        0 => Formato::Auto,
        1 => Formato::Tipo(l.texto()?),
        2 => Formato::Texto,
        3 => Formato::Crudo,
        4 => {
            let (ancho, alto, ppp) = (l.u32()?, l.u32()?, l.u32()?);
            let pixel = if l.u32()? != 0 { Pixel::Gris8 } else { Pixel::Rgb8 };
            Formato::Pixeles(Pagina { ancho, alto, ppp, pixel })
        }
        _ => return Err(nv::Error::FormatoInvalido),
    })
}

fn serializar(g: &Guardado) -> Vec<u8> {
    let mut e = Escritor::default();
    e.u32(g.siguiente).texto(g.predeterminada.as_deref().unwrap_or(""));
    let n = g.recuerdos.len().min(MAX_RECUERDOS);
    e.u32(n as u32);
    for r in g.recuerdos.iter().take(n) {
        e.texto(&r.equipo).texto(&r.nombre).texto(r.direccion.as_deref().unwrap_or("")).u32(u32::from(r.escaner));
        e.trozo(r.huella.as_ref().map_or(&[], |h| &h[..]));
        e.texto(r.lenguaje.map_or("", Lenguaje::nombre));
        match &r.opciones {
            Some(o) => {
                e.u32(1);
                poner_opciones(&mut e, o);
            }
            None => {
                e.u32(0);
            }
        }
        match &r.credencial {
            Some(c) => {
                e.u32(1).texto(&c.usuario).texto(&c.clave);
            }
            None => {
                e.u32(0);
            }
        }
    }
    let n = g.trabajos.len().min(MAX_TRABAJOS);
    e.u32(n as u32);
    for t in g.trabajos.iter().take(n) {
        e.u32(t.id).texto(&t.impresora).texto(&t.titulo);
        poner_formato(&mut e, &t.formato);
        poner_opciones(&mut e, &t.opciones);
    }
    e.0
}

fn entender(datos: &[u8]) -> Result<Guardado, nv::Error> {
    let l = &mut Lector(datos);
    let siguiente = l.u32()?;
    let predeterminada = Some(l.texto()?).filter(|p| !p.is_empty());
    let mut g = Guardado { siguiente, predeterminada, ..Guardado::default() };
    for _ in 0..l.u32()?.min(MAX_RECUERDOS as u32) {
        let mut r = Recuerdo { equipo: l.texto()?, nombre: l.texto()?, ..Recuerdo::default() };
        r.direccion = Some(l.texto()?).filter(|d| !d.is_empty());
        r.escaner = l.u32()? != 0;
        r.huella = <[u8; 32]>::try_from(l.trozo()?).ok();
        r.lenguaje = Lenguaje::de_nombre(&l.texto()?);
        if l.u32()? != 0 {
            r.opciones = Some(leer_opciones(l)?);
        }
        if l.u32()? != 0 {
            r.credencial = Some(Credencial { usuario: l.texto()?, clave: l.texto()? });
        }
        g.recuerdos.push(r);
    }
    for _ in 0..l.u32()?.min(MAX_TRABAJOS as u32) {
        let (id, impresora, titulo) = (l.u32()?, l.texto()?, l.texto()?);
        let formato = leer_formato(l)?;
        let opciones = leer_opciones(l)?;
        g.trabajos.push(TrabajoGuardado { id, impresora, titulo, formato, opciones });
    }
    Ok(g)
}

fn azar<const N: usize>() -> Result<[u8; N], String> {
    let mut a = [0u8; N];
    nv::llamada::azar_obtener(&mut a).map_err(|e| format!("el sistema no da azar: {}", e.nombre()))?;
    Ok(a)
}

/// `[u32 largo][12 de nonce][16 de etiqueta][datos cifrados]`.
fn sellar(llave: &[u8; 32], contexto: &[u8], mut datos: Vec<u8>) -> Result<Vec<u8>, String> {
    let nonce: [u8; 12] = azar()?;
    let etiqueta = cripto::chacha::cifrar(llave, &nonce, contexto, &mut datos);
    let largo = u32::try_from(datos.len()).map_err(|_| String::from("demasiado para guardarlo"))?;
    let mut v = Vec::new();
    v.try_reserve_exact(datos.len().saturating_add(32)).map_err(|_| String::from("sin memoria para guardar"))?;
    v.extend_from_slice(&largo.to_le_bytes());
    v.extend_from_slice(&nonce);
    v.extend_from_slice(&etiqueta);
    v.extend_from_slice(&datos);
    Ok(v)
}

/// Abre el primer sello de `resto` y avanza.
fn abrir_sello(llave: &[u8; 32], contexto: &[u8], resto: &mut &[u8]) -> Option<Vec<u8>> {
    let (largo, r) = resto.split_first_chunk::<4>()?;
    let (nonce, r) = r.split_first_chunk::<12>()?;
    let (etiqueta, r) = r.split_first_chunk::<16>()?;
    let (cifrado, r) = r.split_at_checked(u32::from_le_bytes(*largo) as usize)?;
    let mut datos = cifrado.to_vec();
    if !cripto::chacha::descifrar(llave, nonce, contexto, &mut datos, etiqueta) {
        return None;
    }
    *resto = r;
    Some(datos)
}

/// Lo que ata cada bloque a su trabajo y a su lugar.
fn contexto_de_bloque(id: u32, k: u32) -> [u8; 16] {
    let mut c = [0u8; 16];
    c[..8].copy_from_slice(MAGIA_TRABAJO);
    c[8..12].copy_from_slice(&id.to_le_bytes());
    c[12..].copy_from_slice(&k.to_le_bytes());
    c
}

fn ruta_de_trabajo(id: u32) -> String {
    format!("{}/{}", COLA, id)
}

/// El almacén abierto.
pub struct Almacen {
    a: Archivos,
    llave: [u8; 32],
}

impl Almacen {
    /// Lo abre y devuelve lo que había. Algo dañado no se toca y se dice.
    pub fn abrir(a: Archivos) -> Result<(Almacen, Guardado), String> {
        for d in ["/sistema", DIRECTORIO, COLA] {
            match a.crear_directorio(d, 0o700) {
                Err(e) if !e.es(ErrorArchivos::YaExiste) => return Err(format!("crear {}: {}", d, e)),
                _ => {}
            }
        }
        let llave = match a.leer_todo(LLAVE) {
            Ok(b) => <[u8; 32]>::try_from(&b[..]).map_err(|_| format!("{} no mide 32 bytes: no se toca", LLAVE))?,
            Err(e) if e.es(ErrorArchivos::NoExiste) => {
                let l: [u8; 32] = azar()?;
                a.escribir_archivo(LLAVE, &l, 0o600).map_err(|e| format!("escribir {}: {}", LLAVE, e))?;
                l
            }
            Err(e) => return Err(format!("leer {}: {}", LLAVE, e)),
        };
        let guardado = match a.leer_todo(ESTADO) {
            Ok(b) => {
                let mal = || format!("{} está dañado o no es de {}: no se toca", ESTADO, LLAVE);
                let mut resto = b.strip_prefix(MAGIA).ok_or_else(mal)?;
                let datos = abrir_sello(&llave, MAGIA, &mut resto).ok_or_else(mal)?;
                entender(&datos).map_err(|_| format!("{} no se entiende: no se toca", ESTADO))?
            }
            Err(e) if e.es(ErrorArchivos::NoExiste) => Guardado::default(),
            Err(e) => return Err(format!("leer {}: {}", ESTADO, e)),
        };
        let almacen = Almacen { a, llave };
        almacen.barrer(&guardado);
        Ok((almacen, guardado))
    }

    /// Borra los documentos que ningún trabajo guardado nombra (quedan de un corte).
    fn barrer(&self, g: &Guardado) {
        let Ok(entradas) = self.a.directorio(COLA) else { return };
        for e in entradas {
            let id = core::str::from_utf8(&e.nombre).ok().and_then(|n| n.parse::<u32>().ok());
            if let Some(id) = id
                && !g.trabajos.iter().any(|t| t.id == id)
                && let Err(m) = self.borrar_trabajo(id)
            {
                nv::eprintln!("impresion: {}", m);
            }
        }
    }

    pub fn escribir(&self, g: &Guardado) -> Result<(), String> {
        let mut archivo = MAGIA.to_vec();
        archivo.extend_from_slice(&sellar(&self.llave, MAGIA, serializar(g))?);
        self.a.escribir_archivo(ESTADO_NUEVO, &archivo, 0o600).map_err(|e| format!("escribir {}: {}", ESTADO_NUEVO, e))?;
        self.a.vaciar_todo().map_err(|e| format!("llevar {} al medio: {}", ESTADO_NUEVO, e))?;
        self.a.renombrar(ESTADO_NUEVO, ESTADO).map_err(|e| format!("poner {}: {}", ESTADO, e))
    }

    pub fn escribir_trabajo(&self, id: u32, documento: &Documento) -> Result<(), String> {
        let ruta = ruta_de_trabajo(id);
        let fallo = |e: &dyn core::fmt::Display| format!("escribir {}: {}", ruta, e);
        let f = self.a.abrir(&ruta, abrir::ESCRIBIR | abrir::CREAR | abrir::TRUNCAR, 0o600).map_err(|e| fallo(&e))?;
        let mut desde = 0;
        let mut k = 0u32;
        while desde < documento.largo() {
            let mut bloque = alloc::vec![0; BLOQUE.min(documento.largo() - desde)];
            let n = documento.copiar(desde, &mut bloque);
            bloque.truncate(n);
            let sellado = sellar(&self.llave, &contexto_de_bloque(id, k), bloque)?;
            if f.escribir(&sellado).map_err(|e| fallo(&e))? != sellado.len() {
                return Err(fallo(&"no cupo entero"));
            }
            desde += n.max(1);
            k = k.wrapping_add(1);
        }
        Ok(())
    }

    pub fn leer_trabajo(&self, id: u32) -> Result<Documento, String> {
        let ruta = ruta_de_trabajo(id);
        let b = self.a.leer_todo(&ruta).map_err(|e| format!("leer {}: {}", ruta, e))?;
        let mut resto = &b[..];
        let mut documento = Documento::default();
        let mut k = 0u32;
        while !resto.is_empty() {
            let bloque = abrir_sello(&self.llave, &contexto_de_bloque(id, k), &mut resto).ok_or_else(|| format!("{} está dañado", ruta))?;
            documento.agregar(&bloque)?;
            k = k.wrapping_add(1);
        }
        Ok(documento)
    }

    pub fn borrar_trabajo(&self, id: u32) -> Result<(), String> {
        let ruta = ruta_de_trabajo(id);
        match self.a.borrar(&ruta) {
            Err(e) if !e.es(ErrorArchivos::NoExiste) => Err(format!("borrar {}: {}", ruta, e)),
            _ => Ok(()),
        }
    }
}
