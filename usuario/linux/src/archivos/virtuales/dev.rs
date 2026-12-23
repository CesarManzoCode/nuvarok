//! `/dev`: los aparatos registrados en `APARATOS`, los propios (`null`,
//! `zero`, `full`, `random`, `urandom`, `kmsg`), los enlaces y los puntos
//! donde se montan `shm` y `pts`.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::Any;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use biblioteca as nv;
use nv::sinc::Mutex;
use nv::tiempo::Instante;
use comun::archivos::TipoNodo;

use super::motor::{Carpeta, NodoV, cap, magia, tipo_de};
use super::{APARATOS, Aparato, registrar};
use crate::archivo::{Archivo, Estado, Mapeable, modo, numero_aparato};
use crate::errno::{Errno, Res};
use crate::espera::{self, Cola, ev};
use crate::hilo::Hilo;
use crate::usuario::{Destino, Origen};

static REGISTRADOS: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Propio {
    Nulo,
    Cero,
    Lleno,
    Azar,
}

pub fn registrar_propios() {
    if REGISTRADOS.swap(true, Ordering::SeqCst) {
        return;
    }
    let lista = [
        ("null", 3, Propio::Nulo),
        ("zero", 5, Propio::Cero),
        ("full", 7, Propio::Lleno),
        ("random", 8, Propio::Azar),
        ("urandom", 9, Propio::Azar),
    ];
    for (nombre, menor, que) in lista {
        registrar(Aparato {
            ruta: String::from(nombre),
            modo: modo::CARACTERES | 0o666,
            grupo: 0,
            mayor: 1,
            menor,
            abrir: alloc::boxed::Box::new(move |_, _| Ok(Arc::new(Basico { que, menor }))),
        });
    }
    registrar(Aparato {
        ruta: String::from("kmsg"),
        modo: modo::CARACTERES | 0o644,
        grupo: 0,
        mayor: 1,
        menor: 11,
        abrir: alloc::boxed::Box::new(abrir_kmsg),
    });
}

fn estado_de(menor: u32) -> Estado {
    Estado {
        aparato: 0x5,
        nodo: u64::from(menor) + 1,
        modo: modo::CARACTERES | if menor == 11 { 0o644 } else { 0o666 },
        enlaces: 1,
        aparato_propio: numero_aparato(1, menor),
        tamano_bloque: 4096,
        ..Estado::default()
    }
}

struct Basico {
    que: Propio,
    menor: u32,
}

impl Basico {
    /// Llena el destino por trozos; una señal corta las lecturas enormes.
    fn llenar(&self, h: &Hilo, d: &mut Destino<'_>) -> Res<usize> {
        let mut trozo = [0u8; 4096];
        let mut hechos = 0;
        while d.restante() > 0 {
            let n = d.restante().min(trozo.len());
            if self.que == Propio::Azar {
                nv::llamada::azar_obtener(&mut trozo[..n]).map_err(Errno::from)?;
            }
            match d.poner(&trozo[..n]) {
                Ok(p) => hechos += p,
                Err(e) if hechos == 0 => return Err(e),
                Err(_) => break,
            }
            if h.senal_por_atender() {
                break;
            }
        }
        Ok(hechos)
    }
}

impl Archivo for Basico {
    fn leer(&self, h: &Hilo, _posicion: u64, d: &mut Destino<'_>, _espera: bool) -> Res<usize> {
        match self.que {
            Propio::Nulo => Ok(0),
            _ => self.llenar(h, d),
        }
    }

    fn escribir(&self, _h: &Hilo, _posicion: u64, o: &mut Origen<'_>, _espera: bool) -> Res<usize> {
        match self.que {
            Propio::Lleno => Err(Errno::ENOSPC),
            // No se toca la memoria del programa: se dan por escritos.
            Propio::Nulo | Propio::Cero => Ok(o.restante()),
            Propio::Azar => {
                let mut trozo = [0u8; 256];
                let n = o.restante();
                let leidos = o.sacar(&mut trozo)?;
                // Que el núcleo no admita más entropía no es un fallo del programa.
                let _ = nv::llamada::azar_agregar(&trozo[..leidos]);
                Ok(n)
            }
        }
    }

    fn agregar(&self, h: &Hilo, o: &mut Origen<'_>, espera: bool) -> Res<(usize, u64)> {
        self.escribir(h, 0, o, espera).map(|n| (n, 0))
    }

    /// `lseek` en ellos siempre queda en 0.
    fn posicionable(&self) -> bool {
        true
    }

    fn buscar_posicion(&self, _h: &Hilo, _actual: u64, _desplazamiento: i64, _desde: u32) -> Option<Res<u64>> {
        Some(Ok(0))
    }

    fn estado(&self, _h: &Hilo) -> Res<Estado> {
        Ok(estado_de(self.menor))
    }

    fn mapear(&self, _h: &Hilo, _escribible: bool) -> Res<Mapeable> {
        match self.que {
            Propio::Cero => Ok(Mapeable::Anonima),
            _ => Err(Errno::ENODEV),
        }
    }

    fn nombre(&self) -> String {
        String::from("/dev")
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}

/// Lo que los programas escribieron en `/dev/kmsg`: su registro, no el del núcleo.
struct Registro {
    mensajes: Mutex<VecDeque<(u64, Vec<u8>)>>,
    siguiente: AtomicU64,
    cola: Cola,
}

static REGISTRO: Registro =
    Registro { mensajes: Mutex::new(VecDeque::new()), siguiente: AtomicU64::new(0), cola: Cola::nueva() };

const MENSAJES: usize = 512;

fn abrir_kmsg(h: &Hilo, banderas: u32) -> Res<Arc<dyn Archivo>> {
    if banderas & crate::archivo::o::MODO != crate::archivo::o::SOLO_ESCRIBIR && !h.credenciales().puede(cap::REGISTRO) {
        return Err(Errno::EPERM);
    }
    let primero = REGISTRO.mensajes.tomar().front().map_or(0, |m| m.0);
    Ok(Arc::new(Kmsg { desde: AtomicU64::new(primero) }))
}

struct Kmsg {
    desde: AtomicU64,
}

impl Kmsg {
    fn hay(&self) -> bool {
        let desde = self.desde.load(Ordering::SeqCst);
        REGISTRO.mensajes.tomar().back().is_some_and(|m| m.0 >= desde)
    }
}

impl Archivo for Kmsg {
    fn leer(&self, h: &Hilo, _posicion: u64, d: &mut Destino<'_>, espera: bool) -> Res<usize> {
        if !self.hay() {
            if !espera {
                return Err(Errno::EAGAIN);
            }
            espera::esperar(h, &[(&REGISTRO.cola, ev::LECTURA)], None, || self.hay().then_some(Ok(())))?;
        }
        let desde = self.desde.load(Ordering::SeqCst);
        let mensaje = REGISTRO.mensajes.tomar().iter().find(|m| m.0 >= desde).cloned();
        let Some((numero, texto)) = mensaje else {
            return Err(Errno::EAGAIN);
        };
        // Un registro por lectura, entero.
        if texto.len() > d.restante() {
            return Err(Errno::EINVAL);
        }
        self.desde.store(numero + 1, Ordering::SeqCst);
        d.poner(&texto)
    }

    fn escribir(&self, _h: &Hilo, _posicion: u64, o: &mut Origen<'_>, _espera: bool) -> Res<usize> {
        let n = o.restante();
        if n > 1024 {
            return Err(Errno::EINVAL);
        }
        let mut v = alloc::vec![0u8; n];
        let leidos = o.sacar(&mut v)?;
        v.truncate(leidos);
        while v.last() == Some(&b'\n') {
            v.pop();
        }
        {
            let mut m = REGISTRO.mensajes.tomar();
            let numero = REGISTRO.siguiente.fetch_add(1, Ordering::SeqCst);
            let us = Instante::ahora().como_ns() / 1000;
            let mut texto = format!("12,{numero},{us},-;").into_bytes();
            texto.extend_from_slice(&v);
            texto.push(b'\n');
            if m.len() >= MENSAJES {
                m.pop_front();
            }
            m.push_back((numero, texto));
        }
        REGISTRO.cola.despertar(ev::LECTURA);
        Ok(n)
    }

    fn listo(&self, _h: &Hilo) -> u32 {
        if self.hay() { ev::LECTURA | ev::ESCRITURA } else { ev::ESCRITURA }
    }

    fn colas(&self) -> Vec<&Cola> {
        alloc::vec![&REGISTRO.cola]
    }

    fn estado(&self, _h: &Hilo) -> Res<Estado> {
        Ok(estado_de(11))
    }

    fn nombre(&self) -> String {
        String::from("/dev/kmsg")
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}

const ENLACES: [(&str, &str); 5] = [
    ("core", "/proc/kcore"),
    ("fd", "/proc/self/fd"),
    ("stderr", "/proc/self/fd/2"),
    ("stdin", "/proc/self/fd/0"),
    ("stdout", "/proc/self/fd/1"),
];
const PUNTOS: [(&str, u32); 2] = [("pts", 0o755), ("shm", 0o1777)];

/// Una carpeta de `/dev`: lo que hay bajo `prefijo` en `APARATOS`.
struct Dev {
    /// Vacío o terminado en `/`.
    prefijo: String,
}

impl Dev {
    fn contenido(&self) -> BTreeMap<Vec<u8>, NodoV> {
        let mut todo = BTreeMap::new();
        let aparatos: Vec<Arc<Aparato>> = APARATOS.tomar().clone();
        for a in aparatos {
            let Some(resto) = a.ruta.strip_prefix(self.prefijo.as_str()) else {
                continue;
            };
            match resto.split_once('/') {
                Some((carpeta, _)) => {
                    let prefijo = format!("{}{}/", self.prefijo, carpeta);
                    todo.insert(carpeta.as_bytes().to_vec(), NodoV::carpeta(Dev { prefijo }, 0o755));
                }
                None => {
                    let (b, grupo) = (a.clone(), a.grupo);
                    let nodo = NodoV::especial(a.modo, a.mayor, a.menor, move |h, banderas| (b.abrir)(h, banderas));
                    todo.insert(resto.as_bytes().to_vec(), nodo.de(0, grupo));
                }
            }
        }
        if self.prefijo.is_empty() {
            for (nombre, destino) in ENLACES {
                todo.insert(nombre.as_bytes().to_vec(), NodoV::enlace(destino));
            }
            for (nombre, permisos) in PUNTOS {
                let vacia: BTreeMap<Vec<u8>, NodoV> = BTreeMap::new();
                todo.insert(nombre.as_bytes().to_vec(), NodoV::carpeta(vacia, permisos));
            }
        }
        todo
    }
}

impl Carpeta for Dev {
    fn listar(&self, _h: &Hilo) -> Res<Vec<(Vec<u8>, TipoNodo)>> {
        Ok(self.contenido().into_iter().map(|(n, v)| (n, tipo_de(v.modo))).collect())
    }

    fn buscar(&self, _h: &Hilo, nombre: &[u8]) -> Res<NodoV> {
        self.contenido().remove(nombre).ok_or(Errno::ENOENT)
    }
}

pub fn raiz() -> NodoV {
    registrar_propios();
    NodoV::carpeta(Dev { prefijo: String::new() }, 0o755).en_volumen(magia::TMPFS)
}
