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
//! - Cada nodo mapeado tiene **un solo objeto de memoria**, que comparten todos
//!   los que lo mapean: lo que uno escribe lo ven los demás al momento (E-243).
//! - El objeto cubre el tamaño del archivo redondeado a página y lo sigue: al
//!   crecer o truncarse el archivo cambia de tamaño. Quien ya lo mapeó ve lo
//!   que su mapeo cubría; para ver lo nuevo mapea otra vez.
//!
//! # Lo que se entrega de más
//! El núcleo pide a lo más 16 páginas por vez. A quien recorre el mapeo en
//! secuencia se le entregan de paso las que siguen y ya están en la caché, y
//! detrás se anticipan otras; al que salta se le trae, sin prisa, lo que rodea
//! a lo que pidió. Las páginas que el objeto ya tenía no se reemplazan.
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
use nv::interfaz::{MEMORIA_REDIMENSIONABLE, OperacionPaginador, Paquete, derechos, paquete};
use nv::tiempo::Instante;
use nv::{Error, Memoria, eprintln};
use comun::archivos::ErrorArchivos;
use comun::bloques::ErrorBloques;

use crate::estado::{Ctx, Fallo, Mapeo, QueAplazado, Salida, credencial_en};
use crate::paginas::{Anticipo, IdVolumen, PAGINA, Secuencia};
use crate::protocolo::{Peticion, mapear};
use crate::servicio::{BASE_PAGINADOR, CLAVE_MARCA, INTENTOS_SIN_ESPERAR, Servicio};

/// Bytes que se entregan de una vez, como mucho, a quien va en secuencia.
const BYTES_ENTREGA: u64 = 256 * 1024;
/// Las páginas que pide el núcleo de una vez: menos de eso no se anticipa.
const VENTANA_INICIAL: u32 = 16;
/// Páginas que se traen alrededor de un salto, como mucho: el trozo de este
/// tamaño, y alineado a él, donde cayó.
const PAGINAS_ALREDEDOR: u64 = 32;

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
        // El objeto que ya tenga ese nodo: dos mapeos de un archivo ven las
        // mismas páginas (E-243).
        let existe = self.mapeo_de_nodo.get(&(vid, u.nodo)).copied();
        let id = match existe {
            Some(id) => {
                self.ajustar_mapeo(id, tamano);
                id
            }
            None => {
                let id = self.siguiente_mapeo;
                let paginador = self.paginador.as_ref().ok_or(Error::NoSoportado)?;
                let memoria = paginador.crear_memoria(&self.puerto, BASE_PAGINADOR + id, tamano, MEMORIA_REDIMENSIONABLE)?;
                self.siguiente_mapeo += 1;
                self.abrir_nodo(u);
                self.mapeo_de_nodo.insert((vid, u.nodo), id);
                self.mapeos.insert(
                    id,
                    Mapeo {
                        id,
                        usos: Vec::new(),
                        escritor: c.clave,
                        volumen: vid,
                        ubicacion: u,
                        memoria,
                        tamano,
                        escribible: false,
                        posible_sucio: false,
                        por_marcar: false,
                        secuencia: Secuencia::default(),
                    },
                );
                id
            }
        };
        let m = self.mapeos.get_mut(&id).ok_or(Error::Interno)?;
        // Quien lee un archivo lo puede ejecutar: podría copiarlo y ejecutar la
        // copia. Si el archivo se deja ejecutar lo decide quien lo carga (E-265).
        let mut d = derechos::DUPLICAR
            | derechos::TRANSFERIR
            | derechos::LEER
            | derechos::MAPEAR
            | derechos::EJECUTAR
            | derechos::LEER_PROPIEDADES;
        if escribible {
            d |= derechos::ESCRIBIR;
            m.escribible = true;
            m.escritor = c.clave;
        }
        let copia = match m.memoria.manija().duplicar(d) {
            Ok(copia) => copia,
            Err(e) => {
                self.soltar_si_sin_usos(id);
                return Err(e.into());
            }
        };
        match m.usos.iter_mut().find(|(k, _)| *k == c.clave) {
            Some((_, n)) => *n = n.saturating_add(1),
            None => m.usos.push((c.clave, 1)),
        }
        let mut s = Salida::vacia();
        s.respuesta.a = m.tamano;
        s.respuesta.b = id;
        s.manijas.push(copia);
        Ok(s)
    }

    pub(crate) fn op_desmapear(&mut self, c: &Ctx, p: &Peticion) -> Result<Salida, Fallo> {
        let id = p.a;
        let uso = self.mapeos.get_mut(&id).and_then(|m| {
            let i = m.usos.iter().position(|(k, _)| *k == c.clave)?;
            Some((m, i))
        });
        let Some((m, i)) = uso else { return Err(ErrorArchivos::NoExiste.into()) };
        m.usos[i].1 -= 1;
        if m.usos[i].1 == 0 {
            m.usos.remove(i);
        }
        self.soltar_si_sin_usos(id);
        Ok(Salida::vacia())
    }

    fn soltar_si_sin_usos(&mut self, id: u64) {
        if self.mapeos.get(&id).is_some_and(|m| m.usos.is_empty()) {
            self.quitar_mapeo(id);
        }
    }

    /// La conexión se fue: sus usos de mapeos también.
    pub(crate) fn soltar_mapeos_de_conexion(&mut self, clave: u64) {
        let ids: Vec<u64> = self.mapeos.values().filter(|m| m.usos.iter().any(|(k, _)| *k == clave)).map(|m| m.id).collect();
        for id in ids {
            // Lo que escribió va al formato mientras su credencial existe.
            self.sincronizar_mapeo(id);
            if let Some(m) = self.mapeos.get_mut(&id) {
                m.usos.retain(|(k, _)| *k != clave);
            }
            self.soltar_si_sin_usos(id);
        }
    }

    /// Suelta un mapeo: lo que el cliente escribió en él pasa a la caché.
    pub(crate) fn quitar_mapeo(&mut self, id: u64) {
        self.sincronizar_mapeo(id);
        if let Some(m) = self.mapeos.remove(&id) {
            self.mapeo_de_nodo.remove(&(m.volumen, m.ubicacion.nodo));
            self.cerrar_nodo(m.ubicacion);
        }
    }

    /// El objeto de un mapeo sigue el tamaño de su archivo.
    fn ajustar_mapeo(&mut self, id: u64, tamano: u64) {
        let Some(m) = self.mapeos.get_mut(&id) else { return };
        if m.tamano == tamano {
            return;
        }
        match m.memoria.redimensionar(tamano) {
            Ok(()) => m.tamano = tamano,
            // Con páginas fijadas no se puede encoger: se queda como está.
            Err(e) => eprintln!("archivos: no se pudo cambiar el tamaño del mapeo {}: {} ({:?})", id, e.nombre(), e),
        }
    }

    /// Los mapeos del nodo crecen hasta cubrir `fin`; si el archivo se trunca,
    /// encogen.
    pub(crate) fn ajustar_mapeos_de(&mut self, vid: IdVolumen, nodo: u64, fin: u64, truncado: bool) {
        let Some(id) = self.mapeo_de_nodo.get(&(vid, nodo)).copied() else { return };
        let tamano = fin.max(1).div_ceil(PAGINA as u64).saturating_mul(PAGINA as u64);
        if truncado || self.mapeos.get(&id).is_some_and(|m| tamano > m.tamano) {
            self.ajustar_mapeo(id, tamano);
        }
    }

    // ---- Paquetes del paginador -----------------------------------------

    /// `intentos` son las veces que ya se aplazó.
    pub(crate) fn atender_paginador(&mut self, p: Paquete, intentos: u32) {
        let id = p.clave - BASE_PAGINADOR;
        match p.tipo {
            paquete::PAGINADOR_LEER => {
                let antes = self.esperar_lecturas(intentos >= INTENTOS_SIN_ESPERAR);
                let falta = !self.servir_lectura(id, p.datos[1], p.datos[2]);
                if falta {
                    self.aplazar(QueAplazado::Pagina(p), intentos);
                }
                self.esperar_lecturas(antes);
            }
            paquete::PAGINADOR_ESCRIBIR => {
                if let Some(m) = self.mapeos.get_mut(&id) {
                    m.posible_sucio = true;
                }
            }
            paquete::PAGINADOR_SUCIAS => self.recibir_sucias(id, p.datos[1], p.datos[2]),
            _ => {}
        }
    }

    /// Entrega al cliente las páginas que faltan, sacadas de la caché. `false` si hay
    /// que repetirlo cuando llegue lo que falta.
    fn servir_lectura(&mut self, id: u64, desplazamiento: u64, largo: u64) -> bool {
        let Some(m) = self.mapeos.get(&id) else { return true };
        let (vid, nodo, mut sec) = (m.volumen, m.ubicacion.nodo, m.secuencia);
        let fin = desplazamiento + largo;
        let en_secuencia = desplazamiento == sec.fin_esperado;
        let mut total = largo;
        if en_secuencia {
            sec.ventana = sec.ventana.max(VENTANA_INICIAL);
            let caben = BYTES_ENTREGA.saturating_sub(largo).min(m.tamano.saturating_sub(fin)) / PAGINA as u64;
            total += self.paginas.seguidas(vid, nodo, fin / PAGINA as u64, caben as usize) as u64 * PAGINA as u64;
        }
        let mut buf = core::mem::take(&mut self.trabajo);
        if buf.len() < total as usize {
            buf.resize(total as usize, 0);
        }
        let datos = &mut buf[..total as usize];
        let leido = match self.volumenes.get_mut(&vid) {
            Some(vol) => self
                .paginas
                .leer(vid, vol.volumen.como_sistema(), nodo, desplazamiento, datos, &mut sec)
                .map_err(|e| if e == ErrorArchivos::Bloques(ErrorBloques::Pendiente) { Error::DebeEsperar } else { Error::Hardware }),
            None => Err(Error::EstadoIncorrecto),
        };
        if leido == Err(Error::DebeEsperar) {
            self.trabajo = buf;
            return false;
        }
        let entrega = leido.and_then(|n| {
            datos[n..].fill(0);
            self.entregar(id, desplazamiento, datos).or_else(|e| {
                // Lo que nadie pidió no puede hacer fallar lo pedido.
                if total > largo { self.entregar(id, desplazamiento, &datos[..largo as usize]) } else { Err(e) }
            })
        });
        self.trabajo = buf;
        match entrega {
            Ok(()) => {
                if let Some(m) = self.mapeos.get_mut(&id) {
                    m.secuencia = sec;
                }
                let alrededor = PAGINAS_ALREDEDOR.min(u64::from(self.paginas.ventana_maxima()));
                if !en_secuencia && alrededor > 0 {
                    let desde = desplazamiento / PAGINA as u64 / alrededor * alrededor;
                    let hasta = desde + alrededor - 1;
                    self.paginas.anotar_anticipo(Anticipo { vol: vid, nodo, desde, hasta, seguro: false });
                }
            }
            Err(e) => {
                eprintln!(
                    "archivos: no se pudo entregar el rango {:#x}+{:#x} del mapeo {}: {} ({:?})",
                    desplazamiento,
                    largo,
                    id,
                    e.nombre(),
                    e
                );
                if let (Some(m), Some(paginador)) = (self.mapeos.get(&id), self.paginador.as_ref()) {
                    let _ = paginador.operar(&m.memoria, OperacionPaginador::Fallar, desplazamiento, largo, e as u64);
                }
            }
        }
        true
    }

    /// Mueve páginas enteras al objeto de un mapeo. Pasan por una memoria que se
    /// reutiliza: al entregarlas, las suyas quedan en ceros.
    fn entregar(&mut self, id: u64, desplazamiento: u64, datos: &[u8]) -> Result<(), Error> {
        let largo = datos.len() as u64;
        let (Some(m), Some(paginador)) = (self.mapeos.get(&id), self.paginador.as_ref()) else {
            return Err(Error::EstadoIncorrecto);
        };
        let fuente = match self.fuente.take() {
            Some((memoria, tamano)) if tamano >= largo => (memoria, tamano),
            _ => (Memoria::crear(largo.max(BYTES_ENTREGA))?, largo.max(BYTES_ENTREGA)),
        };
        fuente.0.escribir(0, datos)?;
        paginador.proveer(&m.memoria, desplazamiento, largo, &fuente.0, 0)?;
        self.fuente = Some(fuente);
        Ok(())
    }

    /// Copia a la caché un tramo que el núcleo dijo que está sucio.
    fn recibir_sucias(&mut self, id: u64, desplazamiento: u64, largo: u64) {
        let Some(m) = self.mapeos.get_mut(&id) else { return };
        m.por_marcar = true;
        let (vid, nodo) = (m.volumen, m.ubicacion.nodo);
        // Lo que escribe un mapeo lo escribe quien lo creó: con su credencial
        // se lleva al formato.
        let quien = self.conexiones.get(&m.escritor).map(|x| credencial_en(&x.credencial, x.zona.as_ref(), m.ubicacion.montaje));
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
        if let Some(id) = self.mapeo_de_nodo.get(&(vid, nodo)).copied() {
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
        // Lo que está sucio en el núcleo se recibe entero ahora: no se puede dejar a
        // medias aunque se esté atendiendo algo que no espera.
        let antes = self.esperar_lecturas(true);
        self.drenar_paginador();
        self.marcar_escritas();
        self.esperar_lecturas(antes);
    }

    /// Atiende los paquetes `PAGINADOR_SUCIAS`, que ya están en el puerto
    /// cuando `ConsultarSucias` vuelve. Se pone una marca detrás de ellos y se
    /// saca hasta encontrarla: el puerto puede no quedar vacío nunca, porque
    /// una conexión con peticiones sin leer vuelve a él cada vez que se saca
    /// (E-283). Los demás paquetes del paginador se atienden enseguida; de lo
    /// demás se guarda un paquete por clave, que es lo único que se usa de él.
    fn drenar_paginador(&mut self) {
        let mut puesta = false;
        loop {
            if !puesta {
                match self.puerto.encolar_usuario(CLAVE_MARCA, [0; 4]) {
                    Ok(()) => puesta = true,
                    // No cabe: se saca un paquete y se vuelve a intentar.
                    Err(Error::SinRecursos) | Err(Error::SinMemoria) => {}
                    Err(e) => {
                        eprintln!("archivos: no se pudo marcar el puerto: {} ({:?})", e.nombre(), e);
                        return;
                    }
                }
            }
            match self.puerto.esperar_uno(Instante::ahora().plazo()) {
                Ok(p) if p.clave == CLAVE_MARCA => return,
                Ok(p) if p.clave >= BASE_PAGINADOR => self.atender_paginador(p, 0),
                Ok(p) => {
                    if !self.pendientes.iter().any(|x| x.clave == p.clave) {
                        self.pendientes.push_back(p);
                    }
                }
                Err(Error::Interrumpido) => {}
                Err(Error::PlazoVencido) => return,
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
        let Some(m) = self.mapeo_de_nodo.get(&(vid, nodo)).and_then(|id| self.mapeos.get(id)) else { return };
        let Some(paginador) = self.paginador.as_ref() else { return };
        let desde = pos / PAGINA as u64 * PAGINA as u64;
        let hasta = pos.saturating_add(largo).div_ceil(PAGINA as u64).saturating_mul(PAGINA as u64).min(m.tamano);
        if hasta <= desde {
            return;
        }
        if let Err(e) = paginador.operar(&m.memoria, OperacionPaginador::Invalidar, desde, hasta - desde, 0) {
            eprintln!("archivos: Invalidar del mapeo {} falló: {} ({:?})", m.id, e.nombre(), e);
        }
    }
}
