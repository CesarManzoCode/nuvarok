//! Los discos de la máquina con una sola forma: los que atiende `usb` y los
//! internos que atiende `disco`. Quien lista, lee, escribe o monta un disco
//! pasa por aquí y no distingue de qué servicio viene.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::{Canal, Error};
use comun::bloques::{AparatoBloques, ErrorBloques, comprobar_pedido};
use disco::tipo_disco;

use crate::cliente::{Cliente as Archivos, OpcionesMontar};
use crate::protocolo::{ErrorServicio, ResultadoMontaje};

/// Qué servicio atiende un disco y con qué número lo conoce.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origen {
    /// `InfoAlmacen::id`. Vale mientras siga conectado: `usb` se lo puede dar
    /// después a otro aparato.
    Usb(u32),
    /// `InfoDisco::indice`.
    Interno(u32),
    /// Un volumen que armó `capas` con otros discos: el número de su nodo.
    Armado(u32),
}

impl Origen {
    /// Clase (1 USB, 2 interno, 3 armado) y número, para mandarlo por un canal.
    pub fn numeros(self) -> (u32, u32) {
        match self {
            Origen::Usb(id) => (1, id),
            Origen::Interno(i) => (2, i),
            Origen::Armado(n) => (3, n),
        }
    }

    pub fn de_numeros(clase: u32, numero: u32) -> Option<Origen> {
        match clase {
            1 => Some(Origen::Usb(numero)),
            2 => Some(Origen::Interno(numero)),
            3 => Some(Origen::Armado(numero)),
            _ => None,
        }
    }
}

impl core::fmt::Display for Origen {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Origen::Usb(id) => write!(f, "USB {:#x}", id),
            Origen::Interno(i) => write!(f, "interno {}", i),
            Origen::Armado(n) => write!(f, "armado {}", n),
        }
    }
}

/// El tramo de un disco sobre el que está un montaje.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tramo {
    pub origen: Origen,
    pub primero: u64,
    pub cantidad: u64,
}

/// Un disco listo para usarse. Dos iguales son el mismo aparato en el mismo lugar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Disco {
    pub origen: Origen,
    pub tamano_bloque: u32,
    pub bloques: u64,
    pub nombre: String,
    /// Lo demás que el aparato dice de sí (fabricante, revisión, serie).
    marcas: Vec<u8>,
}

impl Disco {
    fn de_usb(a: &usb::InfoAlmacen) -> Disco {
        let mut marcas = Vec::new();
        marcas.extend_from_slice(&a.fabricante.to_le_bytes());
        marcas.extend_from_slice(&a.producto.to_le_bytes());
        marcas.extend_from_slice(&a.revision);
        Disco {
            origen: Origen::Usb(a.id),
            tamano_bloque: a.tamano_bloque,
            bloques: a.bloques,
            nombre: String::from(format!("{} {}", a.vendedor().trim(), a.modelo().trim()).trim()),
            marcas,
        }
    }

    fn de_interno(d: &disco::InfoDisco) -> Disco {
        let mut marcas = Vec::new();
        marcas.extend_from_slice(&d.serie);
        marcas.extend_from_slice(&d.firmware);
        Disco {
            origen: Origen::Interno(d.indice),
            tamano_bloque: d.tamano_sector,
            bloques: d.sectores,
            nombre: String::from(d.modelo().trim()),
            marcas,
        }
    }

    fn de_armado(d: &disco::InfoDisco) -> Disco {
        // Lo que lo distingue es su nombre, que `capas` da como serie.
        Disco { origen: Origen::Armado(d.indice), nombre: String::from(format!("{} «{}»", d.modelo().trim(), d.serie().trim())), ..Disco::de_interno(d) }
    }
}

/// Lo que hay en este momento.
#[derive(Default)]
pub struct Lista {
    pub discos: Vec<Disco>,
    /// Lo que no se pudo listar o no quedó listo, y por qué.
    pub fallos: Vec<String>,
    /// Si cada servicio contestó (si no, de los suyos no se sabe nada).
    pub usb: bool,
    pub internos: bool,
    pub armados: bool,
}

/// Las conexiones con los servicios; la que falte no aporta discos.
#[derive(Default)]
pub struct Discos {
    pub usb: Option<usb::Cliente>,
    pub internos: Option<disco::Cliente>,
    /// Con `capas`, que habla como `disco`.
    pub armados: Option<disco::Cliente>,
}

impl Discos {
    /// Las unidades ópticas que tienen un disco con datos. No van en `listar`: ni
    /// se escriben por bloques ni llevan particiones.
    pub fn opticas(&self) -> Result<Vec<Disco>, Error> {
        let Some(c) = &self.internos else { return Ok(Vec::new()) };
        let puestas = |d: &&disco::InfoDisco| d.tipo == tipo_disco::ATAPI && d.sectores != 0;
        Ok(c.listar()?.iter().filter(puestas).map(Disco::de_interno).collect())
    }

    pub fn listar(&self) -> Lista {
        let mut l = Lista::default();
        if let Some(c) = &self.usb {
            match c.almacenes() {
                Ok(v) => {
                    l.usb = true;
                    for a in &v {
                        if a.listo() && a.tamano_bloque != 0 {
                            l.discos.push(Disco::de_usb(a));
                        } else {
                            l.fallos.push(format!("el disco USB {:#x} no quedó listo: {}", a.id, a.error()));
                        }
                    }
                }
                Err(e) => l.fallos.push(format!("usb no dio sus discos: {}", e)),
            }
        }
        let sirve = |d: &&disco::InfoDisco| d.tipo == tipo_disco::ATA && d.sectores != 0 && d.tamano_sector != 0;
        if let Some(c) = &self.internos {
            match c.listar() {
                Ok(v) => {
                    l.internos = true;
                    l.discos.extend(v.iter().filter(sirve).map(Disco::de_interno));
                }
                Err(e) => l.fallos.push(format!("disco no dio los suyos: {} ({:?})", e.nombre(), e)),
            }
        }
        if let Some(c) = &self.armados {
            match c.listar() {
                Ok(v) => {
                    l.armados = true;
                    l.discos.extend(v.iter().filter(sirve).map(Disco::de_armado));
                }
                Err(e) => l.fallos.push(format!("capas no dio los suyos: {} ({:?})", e.nombre(), e)),
            }
        }
        l
    }

    /// `[primero, primero + cantidad)` del disco como aparato de bloques. Sin
    /// la conexión con su servicio, todo pedido falla.
    pub fn bloques(&self, d: &Disco, primero: u64, cantidad: u64, solo_lectura: bool) -> Bloques<'_> {
        Bloques { discos: self, origen: d.origen, tamano: d.tamano_bloque, primero, cantidad, solo_lectura, ultimo: None }
    }

    /// Otra conexión con el servicio de ese disco, para dársela a otro.
    pub fn conectar_canal(&self, o: Origen) -> Result<Canal, Error> {
        let c = match o {
            Origen::Usb(_) => return self.usb.as_ref().ok_or(Error::NoEncontrado)?.conectar_canal(),
            Origen::Interno(_) => &self.internos,
            Origen::Armado(_) => &self.armados,
        };
        let c = c.as_ref().ok_or(Error::NoEncontrado)?;
        c.conectar_canal(c.es_solo_lectura())
    }

    /// Monta por `archivos` un tramo del disco. Con `formato` vacío lo
    /// reconoce el servicio.
    #[allow(clippy::too_many_arguments)]
    pub fn montar(
        &self,
        archivos: &Archivos,
        punto: &str,
        d: &Disco,
        primero: u64,
        cantidad: u64,
        formato: &str,
        opciones: &OpcionesMontar,
    ) -> Result<(u32, ResultadoMontaje), ErrorServicio> {
        let canal = self.conectar_canal(d.origen).map_err(ErrorServicio::Sistema)?;
        archivos.montar_disco(punto, &canal, d.origen, d.tamano_bloque, primero, cantidad, formato, opciones)
    }
}

/// Un tramo de un disco. Los códigos de `ErrorBloques::Aparato` son los de
/// `Error`; el detalle completo del último fallo queda en `ultimo_error`.
pub struct Bloques<'a> {
    discos: &'a Discos,
    origen: Origen,
    tamano: u32,
    primero: u64,
    cantidad: u64,
    solo_lectura: bool,
    ultimo: Option<(Error, String)>,
}

impl Bloques<'_> {
    pub fn ultimo_error(&self) -> Option<&(Error, String)> {
        self.ultimo.as_ref()
    }

    fn anotar(&mut self, error: Error, texto: String) -> ErrorBloques {
        self.ultimo = Some((error, texto));
        ErrorBloques::Aparato(error as u64)
    }

    fn por_usb<T>(&mut self, id: u32, f: impl FnOnce(&mut usb::BloquesUsb<'_>) -> Result<T, ErrorBloques>) -> Result<T, ErrorBloques> {
        let Some(c) = &self.discos.usb else {
            return Err(self.anotar(Error::NoEncontrado, String::from("no hay conexión con el servicio usb")));
        };
        let mut b = usb::BloquesUsb::nuevo(c, id, self.tamano, self.primero, self.cantidad, self.solo_lectura);
        let r = f(&mut b);
        if let (Err(_), Some(e)) = (&r, b.ultimo_error()) {
            self.ultimo = Some((e.error, format!("{}", e)));
        }
        r
    }

    fn por_disco(&mut self, i: u32, f: impl FnOnce(&disco::Cliente) -> Result<(), Error>) -> Result<(), ErrorBloques> {
        let origen = self.origen;
        let servicio = if matches!(origen, Origen::Armado(_)) { &self.discos.armados } else { &self.discos.internos };
        let Some(c) = servicio else {
            return Err(self.anotar(Error::NoEncontrado, format!("no hay conexión con el servicio del disco {}", origen)));
        };
        let Err(e) = f(c) else { return Ok(()) };
        // El servicio guarda lo que dijo el aparato; lo último es lo de ahora.
        let dicho = match e {
            Error::Hardware => c.errores(i).ok().and_then(|t| t.lines().last().map(String::from)),
            _ => None,
        };
        Err(self.anotar(e, format!("{} [{:?} ({})]", dicho.unwrap_or_else(|| format!("disco {}", origen)), e, e.nombre())))
    }
}

impl AparatoBloques for Bloques<'_> {
    fn tamano_bloque(&self) -> usize {
        self.tamano as usize
    }

    fn cantidad_bloques(&self) -> u64 {
        self.cantidad
    }

    fn leer(&mut self, bloque: u64, destino: &mut [u8]) -> Result<(), ErrorBloques> {
        match self.origen {
            Origen::Usb(id) => self.por_usb(id, |b| b.leer(bloque, destino)),
            Origen::Interno(i) | Origen::Armado(i) => {
                comprobar_pedido(self.tamano as usize, self.cantidad, bloque, destino.len())?;
                let lba = self.primero + bloque;
                self.por_disco(i, |c| if destino.is_empty() { Ok(()) } else { c.leer(disco::Objetivo::disco(i), lba, destino) })
            }
        }
    }

    fn escribir(&mut self, bloque: u64, origen: &[u8]) -> Result<(), ErrorBloques> {
        if self.solo_lectura {
            return Err(ErrorBloques::SoloLectura);
        }
        match self.origen {
            Origen::Usb(id) => self.por_usb(id, |b| b.escribir(bloque, origen)),
            Origen::Interno(i) | Origen::Armado(i) => {
                comprobar_pedido(self.tamano as usize, self.cantidad, bloque, origen.len())?;
                let lba = self.primero + bloque;
                self.por_disco(i, |c| if origen.is_empty() { Ok(()) } else { c.escribir(disco::Objetivo::disco(i), lba, origen, false) })
            }
        }
    }

    fn vaciar(&mut self) -> Result<(), ErrorBloques> {
        if self.solo_lectura {
            return Ok(());
        }
        match self.origen {
            Origen::Usb(id) => self.por_usb(id, |b| b.vaciar()),
            Origen::Interno(i) | Origen::Armado(i) => self.por_disco(i, |c| c.vaciar(i)),
        }
    }

    fn solo_lectura(&self) -> bool {
        self.solo_lectura
    }
}
