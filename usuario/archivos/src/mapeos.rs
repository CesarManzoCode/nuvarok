//! Archivos mapeados en memoria con las páginas de la caché.
//!
//! `MAPEAR` crea un objeto de memoria **paginado por el servicio**
//! (`Paginador::crear_memoria`) y entrega al cliente una copia con los
//! derechos recortados. Cuando el cliente toca una página que no está
//! presente, el núcleo manda un paquete `PAGINADOR_LEER` al puerto del
//! servicio, que la saca de la caché de páginas del archivo (la trae del
//! formato si falta, como cualquier lectura) y la entrega con `proveer`:
//! lo que el cliente ve mapeado es la misma caché que ven `LEER` y `ESCRIBIR`.
//!
//! # Coherencia
//! - Lo que el cliente escribe en el mapeo deja la página sucia en el núcleo
//!   (`PAGINADOR_ESCRIBIR` avisa de la primera escritura). Antes de que
//!   cualquiera lea el archivo, lo escriba o lo lleve al medio, el servicio
//!   pide la lista de páginas sucias (`ConsultarSucias`), copia su contenido
//!   a la caché (donde quedan sucias, para ir al medio con la escritura
//!   diferida) y las marca escritas (`Escrito`).
//! - Lo que se escribe con `ESCRIBIR` o se trunca después se descarta del
//!   mapeo (`Invalidar`): la siguiente vez que el cliente lo toque, se vuelve
//!   a leer de la caché.
//! - Un mapeo cubre el tamaño que tenía el archivo al mapearlo (redondeado a
//!   página); si el archivo crece después, lo nuevo no se ve por ese mapeo.
//!
//! # Cuidado
//! El servicio **nunca** debe leer ni escribir (`Memoria::leer`/`escribir`) un
//! objeto de memoria paginado por él mismo en una página que no está
//! presente: se bloquearía esperando un paquete que solo él puede atender.
//! Solo lee páginas que el núcleo acaba de decir que están sucias (presentes)
//! y, por la misma razón, el cliente no debe pasar a `LEER_MEMORIA` o
//! `ESCRIBIR_MEMORIA` un mapeo de este mismo servicio.
//!
//! El núcleo avisa `PAGINADOR_CERRADA` cuando la memoria ya no tiene ninguna
//! manija; como el servicio retiene la suya, ese aviso no llega mientras el
//! mapeo existe: el servicio suelta el mapeo con `DESMAPEAR` o al cerrarse la
//! conexión que lo creó.

use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::interfaz::{OperacionPaginador, Paquete, derechos, paquete};
use nv::tiempo::Instante;
use nv::{Error, Memoria, eprintln};
use comun::archivos::ErrorArchivos;

use crate::estado::{Ctx, Fallo, Mapeo, Salida};
use crate::paginas::{IdVolumen, PAGINA, Secuencia};
use crate::protocolo::{Peticion, mapear};
use crate::servicio::{BASE_PAGINADOR, Servicio};

impl Servicio {
    pub(crate) fn op_mapear(&mut self, c: &Ctx, p: &Peticion) -> Result<Salida, Fallo> {
        let (u, vid, leer, escribir, regular) = {
            let conexion = self.conexiones.get(&c.clave).ok_or(Error::ManijaInvalida)?;
            let f = conexion.archivos.get(&p.manija).ok_or(Error::ManijaInvalida)?;
            (f.ubicacion, f.volumen, f.leer, f.escribir, f.regular)
        };
        if !regular {
            return Err(ErrorArchivos::ArgumentoInvalido.into());
        }
        if !leer {
            return Err(ErrorArchivos::SinPermiso.into());
        }
        let escribible = p.opciones & mapear::ESCRIBIR != 0;
        if escribible {
            if !escribir {
                return Err(ErrorArchivos::SinPermiso.into());
            }
            self.comprobar_escritura(u.montaje)?;
        }
        if self.paginador.is_none() {
            return Err(Error::NoSoportado.into());
        }
        self.sincronizar_mapeos_de(vid, u.nodo);
        let vol = self.volumenes.get_mut(&vid).ok_or(ErrorArchivos::NodoInvalido)?;
        let tamano_archivo = self.paginas.tamano(vid, vol.volumen.como_sistema(), u.nodo)?;
        let tamano = tamano_archivo.max(1).div_ceil(PAGINA as u64) * PAGINA as u64;
        let id = self.siguiente_mapeo;
        self.siguiente_mapeo += 1;
        let paginador = self.paginador.as_ref().ok_or(Error::NoSoportado)?;
        let memoria = paginador.crear_memoria(&self.puerto, BASE_PAGINADOR + id, tamano, 0)?;
        let mut d = derechos::DUPLICAR | derechos::TRANSFERIR | derechos::LEER | derechos::MAPEAR | derechos::LEER_PROPIEDADES;
        if escribible {
            d |= derechos::ESCRIBIR;
        }
        let copia = memoria.manija().duplicar(d)?;
        self.abrir_nodo(u);
        self.mapeos.insert(
            id,
            Mapeo {
                id,
                conexion: c.clave,
                volumen: vid,
                ubicacion: u,
                memoria,
                tamano,
                escribible,
                posible_sucio: false,
                por_marcar: false,
            },
        );
        let mut s = Salida::vacia();
        s.respuesta.a = tamano;
        s.respuesta.b = id;
        s.manijas.push(copia);
        Ok(s)
    }

    pub(crate) fn op_desmapear(&mut self, c: &Ctx, p: &Peticion) -> Result<Salida, Fallo> {
        let id = p.a;
        match self.mapeos.get(&id) {
            Some(m) if m.conexion == c.clave => {}
            _ => return Err(ErrorArchivos::NoExiste.into()),
        }
        self.quitar_mapeo(id);
        Ok(Salida::vacia())
    }

    /// Suelta un mapeo: lo que el cliente escribió en él pasa a la caché.
    pub(crate) fn quitar_mapeo(&mut self, id: u64) {
        self.sincronizar_mapeo(id);
        if let Some(m) = self.mapeos.remove(&id) {
            self.cerrar_nodo(m.ubicacion);
        }
    }

    // ---- Paquetes del paginador -----------------------------------------

    pub(crate) fn atender_paginador(&mut self, p: Paquete) {
        let id = p.clave - BASE_PAGINADOR;
        match p.tipo {
            paquete::PAGINADOR_LEER => self.servir_lectura(id, p.datos[1], p.datos[2]),
            paquete::PAGINADOR_ESCRIBIR => {
                if let Some(m) = self.mapeos.get_mut(&id) {
                    m.posible_sucio = true;
                }
            }
            paquete::PAGINADOR_SUCIAS => self.recibir_sucias(id, p.datos[1], p.datos[2]),
            _ => {}
        }
    }

    /// Entrega al cliente las páginas que faltan, sacadas de la caché.
    fn servir_lectura(&mut self, id: u64, desplazamiento: u64, largo: u64) {
        let Some(m) = self.mapeos.get(&id) else { return };
        let (vid, nodo) = (m.volumen, m.ubicacion.nodo);
        let mut buf = vec![0u8; largo as usize];
        // Sin lectura anticipada: el núcleo ya pide hasta 16 páginas juntas.
        let mut sec = Secuencia { fin_esperado: u64::MAX, ventana: 0 };
        let resultado = match self.volumenes.get_mut(&vid) {
            Some(vol) => self
                .paginas
                .leer(vid, vol.volumen.como_sistema(), nodo, desplazamiento, &mut buf, &mut sec)
                .map_err(|_| Error::Hardware),
            None => Err(Error::EstadoIncorrecto),
        };
        let Some(m) = self.mapeos.get(&id) else { return };
        let Some(paginador) = self.paginador.as_ref() else { return };
        let entrega = resultado.and_then(|_| {
            let fuente = Memoria::crear(largo)?;
            fuente.escribir(0, &buf)?;
            paginador.proveer(&m.memoria, desplazamiento, largo, &fuente, 0)
        });
        if let Err(e) = entrega {
            eprintln!(
                "archivos: no se pudo entregar el rango {:#x}+{:#x} del mapeo {}: {} ({:?})",
                desplazamiento,
                largo,
                id,
                e.nombre(),
                e
            );
            let _ = paginador.operar(&m.memoria, OperacionPaginador::Fallar, desplazamiento, largo, e as u64);
        }
    }

    /// Copia a la caché un tramo que el núcleo dijo que está sucio.
    fn recibir_sucias(&mut self, id: u64, desplazamiento: u64, largo: u64) {
        let Some(m) = self.mapeos.get_mut(&id) else { return };
        m.por_marcar = true;
        let (vid, nodo) = (m.volumen, m.ubicacion.nodo);
        // Lo que escribe un mapeo lo escribe quien lo creó: con su credencial
        // se lleva al formato.
        let quien = self.conexiones.get(&m.conexion).map(|x| x.credencial);
        let mut buf = vec![0u8; largo as usize];
        // El núcleo dijo que estas páginas están presentes: leerlas no espera.
        if let Err(e) = m.memoria.leer(desplazamiento, &mut buf) {
            eprintln!("archivos: no se pudo leer las páginas sucias del mapeo {}: {} ({:?})", id, e.nombre(), e);
            return;
        }
        let (h, ns) = (self.hora, self.ahora_ns);
        let Some(vol) = self.volumenes.get_mut(&vid) else { return };
        let fs = vol.volumen.como_sistema();
        self.paginas.escritor = quien;
        for (k, trozo) in buf.chunks(PAGINA).enumerate() {
            let pagina = desplazamiento / PAGINA as u64 + k as u64;
            if let Err(e) = self.paginas.recibir_pagina(vid, fs, nodo, pagina, trozo, h, ns) {
                eprintln!("archivos: no se pudo guardar la página {} del mapeo {} en la caché: {}", pagina, id, e);
            }
        }
    }

    /// Pasa a la caché lo que los clientes escribieron en los mapeos del
    /// archivo.
    pub(crate) fn sincronizar_mapeos_de(&mut self, vid: IdVolumen, nodo: u64) {
        if self.mapeos.is_empty() {
            return;
        }
        let ids: Vec<u64> = self
            .mapeos
            .values()
            .filter(|m| m.escribible && m.volumen == vid && m.ubicacion.nodo == nodo)
            .map(|m| m.id)
            .collect();
        for id in ids {
            self.sincronizar_mapeo(id);
        }
    }

    pub(crate) fn sincronizar_mapeo(&mut self, id: u64) {
        let Some(m) = self.mapeos.get_mut(&id) else { return };
        if !m.escribible || !m.posible_sucio {
            return;
        }
        m.posible_sucio = false;
        let tamano = m.tamano;
        let Some(paginador) = self.paginador.as_ref() else { return };
        if let Err(e) = paginador.operar(&m.memoria, OperacionPaginador::ConsultarSucias, 0, tamano, 0) {
            eprintln!("archivos: ConsultarSucias del mapeo {} falló: {} ({:?})", id, e.nombre(), e);
            return;
        }
        self.drenar_paginador();
        self.marcar_escritas();
    }

    /// Los paquetes `PAGINADOR_SUCIAS` ya están en el puerto cuando
    /// `ConsultarSucias` vuelve: se sacan (los demás paquetes se atienden
    /// enseguida si son del paginador, o se guardan para después).
    fn drenar_paginador(&mut self) {
        loop {
            match self.puerto.esperar_uno(Instante::ahora().plazo()) {
                Ok(p) => {
                    if p.clave >= BASE_PAGINADOR {
                        self.atender_paginador(p);
                    } else {
                        self.pendientes.push_back(p);
                    }
                }
                Err(Error::PlazoVencido) | Err(Error::Interrumpido) => return,
                Err(e) => {
                    eprintln!("archivos: no se pudo sacar paquetes del puerto: {} ({:?})", e.nombre(), e);
                    return;
                }
            }
        }
    }

    fn marcar_escritas(&mut self) {
        let Some(paginador) = self.paginador.as_ref() else { return };
        for m in self.mapeos.values_mut() {
            if m.por_marcar {
                m.por_marcar = false;
                if let Err(e) = paginador.operar(&m.memoria, OperacionPaginador::Escrito, 0, m.tamano, 0) {
                    eprintln!("archivos: Escrito del mapeo {} falló: {} ({:?})", m.id, e.nombre(), e);
                }
            }
        }
    }

    /// Descarta de los mapeos del archivo las páginas limpias de un rango
    /// (cambió por otro camino).
    pub(crate) fn invalidar_mapeos_rango(&mut self, vid: IdVolumen, nodo: u64, pos: u64, largo: u64) {
        if self.mapeos.is_empty() {
            return;
        }
        let Some(paginador) = self.paginador.as_ref() else { return };
        for m in self.mapeos.values() {
            if m.volumen != vid || m.ubicacion.nodo != nodo {
                continue;
            }
            let desde = pos / PAGINA as u64 * PAGINA as u64;
            if desde >= m.tamano {
                continue;
            }
            let hasta = pos.saturating_add(largo).div_ceil(PAGINA as u64).saturating_mul(PAGINA as u64).min(m.tamano);
            if hasta <= desde {
                continue;
            }
            if let Err(e) = paginador.operar(&m.memoria, OperacionPaginador::Invalidar, desde, hasta - desde, 0) {
                eprintln!("archivos: Invalidar del mapeo {} falló: {} ({:?})", m.id, e.nombre(), e);
            }
        }
    }
}
