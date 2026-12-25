//! El hilo que busca `CONTROLADORES.PAQ` y lee de él.
//!
//! Lo busca en la partición de la que se arrancó, por su GUID, en los discos de
//! las fuentes que da `inicio`. Si esa partición no aparece y ya no vendrán más
//! fuentes (o el firmware no dijo de cuál se arrancó), sirve el de cualquier otra
//! partición de sistema EFI con la misma huella: la del disco donde está
//! instalado este mismo Nuvarok.
//!
//! Cada vez que hay algo que entregar vuelve a buscarlo y a abrirlo: el paquete
//! puede haber cambiado de lugar (se actualizó el sistema) o ya no estar (se
//! quitó la memoria USB), y entregar bytes de otro archivo sería peor que
//! fallar.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca as nv;
use comun::bloques::AparatoBloques;
use controlador::catalogo::Fuente;
use controlador::indice::{CONTROLADORES, Cabecera, Indice, Lugar, nombre_parte};
use disco::{Objetivo, estado_gpt, gpt};
use fat::Fat;
use nv::interfaz::PLAZO_INFINITO;
use nv::tiempo::{Duracion, Instante, plazo_en};
use nv::{Canal, Error};
use usb::BloquesUsb;

use crate::{Cola, Comun, Encargo, Fallo, MAX_CONTENIDO, cabecera_de, descomprimir, fallo, lugar_en, no_esta};

/// GUID de tipo de la partición de sistema EFI.
const TIPO_ESP: &str = "C12A7328-F81F-11D2-BA4B-00A0C93EC93B";
const CARPETA: &str = "/NUVAROK";
/// Cada cuánto se vuelve a buscar mientras no aparece.
const PERIODO: Duracion = Duracion::desde_ms(500);
/// Cuánto se busca después de la última fuente: el USB todavía recorre puertos.
const ESPERA: Duracion = Duracion::desde_s(30);
/// Bytes de cada lectura.
const TROZO: usize = 1 << 20;

pub enum Orden {
    /// Otra fuente, y la partición de la que se arrancó.
    Fuente(Fuente, Canal, Option<[u8; 16]>),
    /// No vendrán más.
    Fin,
    Encargo(Encargo),
}

/// Lo que se sabe del paquete, para `ESTADO`.
pub struct Situacion {
    pub abierto: bool,
    pub texto: String,
}

impl Default for Situacion {
    fn default() -> Situacion {
        Situacion { abierto: false, texto: String::from("todavía no hay dónde buscarlo") }
    }
}

enum Discos {
    Interno(disco::Cliente),
    Usb(usb::Cliente),
}

/// Un paquete abierto en un volumen montado.
struct Abierto<'a, A: AparatoBloques> {
    volumen: &'a mut Fat<A>,
    indice: Arc<Indice>,
}

fn ruta(parte: u32) -> String {
    format!("{}/{}", CARPETA, nombre_parte(CONTROLADORES, parte))
}

fn leer_en<A: AparatoBloques>(volumen: &mut Fat<A>, ruta: &str, desde: u64, largo: u64) -> Result<Vec<u8>, String> {
    let largo = usize::try_from(largo).ok().filter(|l| *l <= MAX_CONTENIDO).ok_or_else(|| format!("{} bytes de {} son demasiados", largo, ruta))?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(largo).map_err(|_| format!("no hay memoria para {} bytes de {}", largo, ruta))?;
    bytes.resize(largo, 0);
    let mut hecho = 0;
    while hecho < largo {
        let hasta = (hecho + TROZO).min(largo);
        let n = volumen
            .leer(ruta, desde + hecho as u64, &mut bytes[hecho..hasta])
            .map_err(|e| format!("leer {} desde el byte {}: {}", ruta, desde + hecho as u64, e))?;
        if n == 0 {
            return Err(format!("{} termina en el byte {} y tenía que llegar al {}", ruta, desde + hecho as u64, desde + largo as u64));
        }
        hecho += n;
    }
    Ok(bytes)
}

impl<'a, A: AparatoBloques> Abierto<'a, A> {
    /// Abre el paquete del volumen, con todas sus partes enteras y de esta
    /// construcción. `conocido` evita volver a leer un índice igual.
    fn abrir(volumen: &'a mut Fat<A>, conocido: &mut Option<(u64, Arc<Indice>)>) -> Result<Abierto<'a, A>, String> {
        let cabecera = |volumen: &mut Fat<A>, parte: u32| -> Result<Cabecera, String> {
            let ruta = ruta(parte);
            let info = volumen.info(&ruta).map_err(|e| format!("{}: {}", ruta, e))?;
            let c = cabecera_de(&leer_en(volumen, &ruta, 0, Cabecera::BYTES as u64)?).map_err(|t| format!("{}: {}", ruta, t))?;
            if c.parte != parte || c.largo_parte != u64::from(info.tamano) {
                return Err(format!("{} mide {} bytes y dice ser la parte {} de {} bytes: la copia quedó a medias", ruta, info.tamano, c.parte, c.largo_parte));
            }
            Ok(c)
        };
        let primera = cabecera(&mut *volumen, 0)?;
        for parte in 1..primera.partes {
            let c = cabecera(&mut *volumen, parte)?;
            if c.partes != primera.partes || c.suma_indice != primera.suma_indice {
                return Err(format!("{} es de otro paquete que {}", ruta(parte), ruta(0)));
            }
        }
        let indice = match conocido {
            Some((suma, i)) if *suma == primera.suma_indice => Arc::clone(i),
            _ => {
                let bytes = leer_en(volumen, &ruta(0), Cabecera::BYTES as u64, primera.largo_indice)?;
                let i = Arc::new(Indice::leer(&primera, &bytes).map_err(|t| format!("{}: {}", ruta(0), t))?);
                *conocido = Some((primera.suma_indice, Arc::clone(&i)));
                i
            }
        };
        Ok(Abierto { volumen, indice })
    }

    fn leer(&mut self, nombre: &str, lugar: &Lugar) -> Result<Vec<u8>, Fallo> {
        let guardado = leer_en(self.volumen, &ruta(lugar.parte), lugar.desplazamiento, lugar.largo)
            .map_err(|t| fallo(Error::Hardware, format!("«{}»: {}", nombre, t)))?;
        descomprimir(nombre, lugar, guardado)
    }
}

struct Buscador {
    fuentes: Vec<Discos>,
    particion: Option<[u8; 16]>,
    fin: bool,
    /// Hasta cuándo se sigue buscando.
    limite: Instante,
    conocido: Option<(u64, Arc<Indice>)>,
    pendientes: Vec<Encargo>,
}

impl Buscador {
    /// Prueba un volumen: si tiene el paquete, entrega todo lo pendiente.
    fn probar<A: AparatoBloques>(&mut self, comun: &Comun, donde: &str, aparato: A, motivos: &mut Vec<String>) -> bool {
        let mut volumen = match Fat::montar(aparato) {
            Ok(v) => v,
            Err(e) => {
                motivos.push(format!("{}: no se pudo montar: {}", donde, e));
                return false;
            }
        };
        let mut paquete = match Abierto::abrir(&mut volumen, &mut self.conocido) {
            Ok(p) => p,
            Err(t) => {
                motivos.push(format!("{}: {}", donde, t));
                return false;
            }
        };
        comun.aprender(&paquete.indice);
        {
            let mut s = comun.medio.tomar();
            s.abierto = true;
            s.texto = format!("abierto en {}, con {} módulos", donde, paquete.indice.modulos.len());
        }
        for e in core::mem::take(&mut self.pendientes) {
            let r = match lugar_en(&paquete.indice, e.operacion, &e.nombre) {
                Some(lugar) => paquete.leer(&e.nombre, &lugar),
                None => Err(fallo(Error::NoEncontrado, no_esta(&paquete.indice, e.operacion, &e.nombre))),
            };
            e.responder(r);
        }
        true
    }

    /// Si esta partición es una donde buscar en esta pasada.
    fn sirve(&self, exacta: bool, p: &disco::InfoParticion) -> bool {
        if exacta { self.particion == Some(p.unica) } else { gpt::guid_a_texto(&p.tipo) == TIPO_ESP }
    }

    fn en_internos(&mut self, comun: &Comun, cliente: &disco::Cliente, exacta: bool, motivos: &mut Vec<String>) -> bool {
        let discos = match cliente.listar() {
            Ok(d) => d,
            Err(e) => {
                motivos.push(format!("pedir la lista de discos: {} ({:?})", e.nombre(), e));
                return false;
            }
        };
        for d in &discos {
            // Un lector sin disco o un disco sin tabla no son un problema.
            let Ok((_, particiones)) = cliente.particiones(d.indice) else { continue };
            let elegidas: Vec<_> = particiones.iter().filter(|p| self.sirve(exacta, p)).collect();
            for p in elegidas {
                let donde = format!("la partición {} del disco {} («{}»)", p.indice, d.indice, d.modelo());
                match cliente.bloques(Objetivo::particion(d.indice, p.indice)) {
                    Ok(b) => {
                        if self.probar(comun, &donde, b, motivos) {
                            return true;
                        }
                    }
                    Err(e) => motivos.push(format!("{}: {} ({:?})", donde, e.nombre(), e)),
                }
            }
        }
        false
    }

    fn en_usb(&mut self, comun: &Comun, cliente: &usb::Cliente, exacta: bool, motivos: &mut Vec<String>) -> bool {
        let almacenes = match cliente.almacenes() {
            Ok(a) => a,
            Err(e) => {
                motivos.push(format!("pedir la lista de almacenes USB: {}", e));
                return false;
            }
        };
        for a in &almacenes {
            let nombre = format!("la memoria USB «{} {}»", a.vendedor(), a.modelo());
            if !a.listo() {
                motivos.push(format!("{}: no quedó lista: {}", nombre, a.error()));
                continue;
            }
            let mut entero = BloquesUsb::nuevo(cliente, a.id, a.tamano_bloque, 0, a.bloques, true);
            let tabla = gpt::leer_tabla(a.tamano_bloque, a.bloques, &mut |lba, n| {
                let mut v = alloc::vec![0u8; n as usize * a.tamano_bloque as usize];
                entero.leer(lba, &mut v).map(|()| v)
            });
            let tabla = match tabla {
                Ok(t) if t.info.estado == estado_gpt::VALIDA || t.info.estado == estado_gpt::SOLO_RESPALDO => t,
                Ok(_) => continue,
                Err(e) => {
                    motivos.push(format!("{}: leer su tabla de particiones: {:?}", nombre, e));
                    continue;
                }
            };
            let elegidas: Vec<_> = tabla.particiones.iter().filter(|p| self.sirve(exacta, p)).collect();
            for p in elegidas {
                let donde = format!("la partición {} de {}", p.indice, nombre);
                let b = BloquesUsb::nuevo(cliente, a.id, a.tamano_bloque, p.primer_lba, p.sectores(), true);
                if self.probar(comun, &donde, b, motivos) {
                    return true;
                }
            }
        }
        false
    }

    /// Busca el paquete en todas las fuentes y entrega lo pendiente.
    fn buscar(&mut self, comun: &Comun) -> bool {
        let mut motivos = Vec::new();
        let fuentes = core::mem::take(&mut self.fuentes);
        // Primero la partición exacta; las otras, si no se sabe o ya no vendrá.
        let pasadas = [(true, self.particion.is_some()), (false, self.particion.is_none() || self.fin)];
        let mut hallado = false;
        for (exacta, toca) in pasadas {
            for f in fuentes.iter().filter(|_| toca) {
                hallado = hallado
                    || match f {
                        Discos::Interno(c) => self.en_internos(comun, c, exacta, &mut motivos),
                        Discos::Usb(c) => self.en_usb(comun, c, exacta, &mut motivos),
                    };
            }
        }
        self.fuentes = fuentes;
        if !hallado {
            let mut s = comun.medio.tomar();
            s.abierto = false;
            s.texto = if motivos.is_empty() {
                String::from("no se encontró ninguna partición donde pueda estar")
            } else {
                format!("no se encontró: {}", motivos.join(" | "))
            };
        }
        hallado
    }

    fn recibir(&mut self, orden: Orden) {
        match orden {
            Orden::Fuente(fuente, canal, particion) => {
                self.fuentes.push(match fuente {
                    Fuente::Disco => Discos::Interno(disco::Cliente::nuevo_solo_lectura(canal)),
                    Fuente::Usb => Discos::Usb(usb::Cliente::nuevo(canal)),
                });
                self.particion = self.particion.or(particion);
                self.limite = Instante::ahora().mas(ESPERA);
            }
            Orden::Fin => {
                self.fin = true;
                self.limite = Instante::ahora().mas(ESPERA);
            }
            Orden::Encargo(e) => self.pendientes.push(e),
        }
    }
}

/// El cuerpo del hilo. No vuelve.
pub fn correr(comun: &Comun, cola: &Cola<Orden>) -> i64 {
    let mut b = Buscador {
        fuentes: Vec::new(),
        particion: None,
        fin: false,
        limite: Instante::ahora(),
        conocido: None,
        pendientes: Vec::new(),
    };
    // Que se encontró al menos una vez: desde ahí solo se busca si piden algo.
    let mut visto = false;
    loop {
        let buscando = !b.fuentes.is_empty() && (!visto || !b.pendientes.is_empty()) && !(b.fin && b.limite.vencido());
        let plazo = if buscando { plazo_en(PERIODO) } else { PLAZO_INFINITO };
        if let Some(orden) = cola.tomar_hasta(plazo) {
            b.recibir(orden);
            // Lo que ya esté en la cola va en la misma búsqueda.
            while let Some(otra) = cola.tomar_hasta(0) {
                b.recibir(otra);
            }
        }
        if visto && b.pendientes.is_empty() {
            continue;
        }
        if b.buscar(comun) {
            visto = true;
        } else if b.fin && b.limite.vencido() {
            let texto = format!("no se pudo abrir {}: {}", CONTROLADORES, comun.medio.tomar().texto);
            for e in core::mem::take(&mut b.pendientes) {
                let texto = format!("«{}»: {}", e.nombre, texto);
                e.responder(Err(fallo(Error::NoEncontrado, texto)));
            }
        }
    }
}
