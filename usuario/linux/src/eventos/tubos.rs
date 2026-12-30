//! Tuberías y FIFO, y lo que mueve datos por ellas (`splice`, `tee`, `vmsplice`).

use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::any::Any;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use biblioteca::sinc::Mutex;

use super::base::{self, ceros};
use crate::archivo::{Abierto, Archivo, Estado, modo, o};
use crate::errno::{Errno, Res};
use crate::espera::{Cola, esperar, ev};
use crate::hilo::Hilo;
use crate::proceso::TABLA;
use crate::senales::{Info, codigo, num};
use crate::usuario::{self, Destino, Origen};

/// Escrituras de hasta tanto no se parten ni se mezclan.
const ATOMICO: usize = 4096;
const CAPACIDAD: usize = 65536;
/// `/proc/sys/fs/pipe-max-size`.
const CAPACIDAD_MAXIMA: usize = 1 << 20;
const F_SETPIPE_SZ: u32 = 1031;
const F_GETPIPE_SZ: u32 = 1032;
const FIONREAD: u32 = 0x541b;
const SIN_ESPERAR_SPLICE: u32 = 2;
const CAP_SYS_RESOURCE: u32 = 24;

struct Trozo {
    datos: Vec<u8>,
    desde: usize,
    paquete: bool,
}

struct Interior {
    trozos: VecDeque<Trozo>,
    bytes: usize,
    capacidad: usize,
    lectores: u32,
    escritores: u32,
    /// Cuántos extremos de cada lado se han abierto en total: quien espera al
    /// otro lado no lo pierde aunque abra y cierre antes de que despierte.
    lectores_abiertos: u64,
    escritores_abiertos: u64,
}

impl Interior {
    fn libre(&self) -> usize {
        self.capacidad.saturating_sub(self.bytes)
    }

    fn meter(&mut self, datos: &[u8], paquete: bool) -> Res<()> {
        if !paquete
            && let Some(u) = self.trozos.back_mut()
            && !u.paquete
            && u.datos.len() + datos.len() <= ATOMICO
        {
            u.datos.try_reserve(datos.len()).map_err(|_| Errno::ENOMEM)?;
            u.datos.extend_from_slice(datos);
        } else {
            let mut v = Vec::new();
            v.try_reserve_exact(datos.len()).map_err(|_| Errno::ENOMEM)?;
            v.extend_from_slice(datos);
            self.trozos.try_reserve(1).map_err(|_| Errno::ENOMEM)?;
            self.trozos.push_back(Trozo { datos: v, desde: 0, paquete });
        }
        self.bytes += datos.len();
        Ok(())
    }

    /// Hasta `maximo` bytes. Un paquete sale solo, y lo que no cupo se pierde.
    fn sacar(&mut self, maximo: usize) -> Res<(Vec<u8>, bool)> {
        let mut salida = Vec::new();
        salida.try_reserve_exact(maximo.min(self.bytes)).map_err(|_| Errno::ENOMEM)?;
        while salida.len() < maximo {
            let Some(t) = self.trozos.front_mut() else { break };
            if t.paquete && !salida.is_empty() {
                break;
            }
            let resto = &t.datos[t.desde..];
            let n = resto.len().min(maximo - salida.len());
            salida.extend_from_slice(&resto[..n]);
            let paquete = t.paquete;
            self.bytes -= n;
            if paquete {
                self.bytes -= resto.len() - n;
                self.trozos.pop_front();
                return Ok((salida, true));
            }
            t.desde += n;
            if t.desde == t.datos.len() {
                self.trozos.pop_front();
            }
        }
        Ok((salida, false))
    }

    /// Lo que se sacó y no se pudo entregar vuelve al principio.
    fn devolver(&mut self, datos: Vec<u8>, paquete: bool) {
        if datos.is_empty() {
            return;
        }
        self.bytes += datos.len();
        self.trozos.push_front(Trozo { datos, desde: 0, paquete });
    }

    /// Copia de lo que hay, sin consumirlo (`tee`).
    fn copiar(&self, maximo: usize) -> Vec<(Vec<u8>, bool)> {
        let mut quedan = maximo;
        let mut v = Vec::new();
        for t in &self.trozos {
            if quedan == 0 {
                break;
            }
            let resto = &t.datos[t.desde..];
            let n = resto.len().min(quedan);
            v.push((resto[..n].to_vec(), t.paquete));
            quedan -= n;
        }
        v
    }
}

pub struct Tubo {
    nodo: u64,
    /// Es una FIFO: al abrirla se espera al otro lado. Las de `pipe` no esperan nunca,
    /// tampoco al reabrirlas por `/dev/fd/N`.
    con_nombre: bool,
    estado: Mutex<Interior>,
    cola: Cola,
}

static SIGUIENTE: AtomicU64 = AtomicU64::new(2);
/// Las FIFO abiertas, por `(aparato, nodo)`.
static FIFOS: Mutex<BTreeMap<(u64, u64), Weak<Tubo>>> = Mutex::new(BTreeMap::new());

fn tubo_nuevo(con_nombre: bool) -> Arc<Tubo> {
    Arc::new(Tubo {
        con_nombre,
        nodo: SIGUIENTE.fetch_add(1, Ordering::Relaxed),
        estado: Mutex::new(Interior {
            trozos: VecDeque::new(),
            bytes: 0,
            capacidad: CAPACIDAD,
            lectores: 0,
            escritores: 0,
            lectores_abiertos: 0,
            escritores_abiertos: 0,
        }),
        cola: Cola::nueva(),
    })
}

/// Un extremo abierto.
pub struct Extremo {
    tubo: Arc<Tubo>,
    lee: bool,
    escribe: bool,
    /// Se abrió para leer sin escritores: hasta que llegue uno no está colgado.
    sin_escritor_desde: Option<u64>,
    /// `O_DIRECT`: cada escritura es un paquete.
    paquetes: AtomicBool,
}

impl Extremo {
    fn nuevo(tubo: Arc<Tubo>, lee: bool, escribe: bool, banderas: u32) -> Extremo {
        let sin_escritor_desde = {
            let mut e = tubo.estado.tomar();
            if lee {
                e.lectores += 1;
                e.lectores_abiertos += 1;
            }
            if escribe {
                e.escritores += 1;
                e.escritores_abiertos += 1;
            }
            (e.escritores == 0).then_some(e.escritores_abiertos)
        };
        tubo.cola.despertar(ev::TODOS);
        Extremo { tubo, lee, escribe, sin_escritor_desde, paquetes: AtomicBool::new(banderas & o::DIRECTO != 0) }
    }
}

impl Drop for Extremo {
    fn drop(&mut self) {
        let mut eventos = 0;
        {
            let mut e = self.tubo.estado.tomar();
            if self.lee {
                e.lectores -= 1;
                if e.lectores == 0 {
                    eventos |= ev::ERROR;
                }
            }
            if self.escribe {
                e.escritores -= 1;
                if e.escritores == 0 {
                    eventos |= ev::COLGADO;
                }
            }
        }
        if eventos != 0 {
            self.tubo.cola.despertar(eventos);
        }
    }
}

fn romper(h: &Hilo) {
    if let Some(yo) = TABLA.hilo(h.tid) {
        let i = Info::de_proceso(num::PIPE, codigo::USUARIO, h.proceso.pid, h.credenciales().uid);
        // El hilo que escribe existe: no hay error que mostrar.
        let _ = crate::senales::a_hilo(&yo, i);
    }
}

impl Tubo {
    fn leer(&self, h: &Hilo, d: &mut Destino<'_>, espera: bool) -> Res<usize> {
        let quiere = d.restante();
        if quiere == 0 {
            return Ok(0);
        }
        let (datos, paquete) = esperar(h, &[(&self.cola, ev::LECTURA)], None, || {
            let mut e = self.estado.tomar();
            if e.bytes > 0 {
                Some(e.sacar(quiere))
            } else if e.escritores == 0 {
                Some(Ok((Vec::new(), false)))
            } else {
                (!espera).then_some(Err(Errno::EAGAIN))
            }
        })?;
        if datos.is_empty() {
            return Ok(0);
        }
        let n = d.poner(&datos);
        let puestos = *n.as_ref().unwrap_or(&0);
        if puestos < datos.len() {
            self.estado.tomar().devolver(datos[puestos..].to_vec(), paquete);
        }
        self.cola.despertar(ev::ESCRITURA);
        n
    }

    fn escribir(&self, h: &Hilo, origen: &mut Origen<'_>, espera: bool, paquete: bool) -> Res<usize> {
        let total = origen.restante();
        let mut hechos = 0;
        while origen.restante() > 0 {
            let tope = if paquete { ATOMICO } else { CAPACIDAD };
            let mut trozo = ceros(origen.restante().min(tope))?;
            let n = match origen.sacar(&mut trozo) {
                Ok(n) => n,
                Err(e) => return if hechos > 0 { Ok(hechos) } else { Err(e) },
            };
            let entero = paquete || total <= ATOMICO;
            let mut dado = 0;
            while dado < n {
                let puesto = esperar(h, &[(&self.cola, ev::ESCRITURA)], None, || {
                    let mut e = self.estado.tomar();
                    if e.lectores == 0 {
                        return Some(Err(Errno::EPIPE));
                    }
                    let libre = e.libre();
                    if libre >= if entero { n - dado } else { 1 } {
                        let k = libre.min(n - dado);
                        Some(e.meter(&trozo[dado..dado + k], paquete).map(|()| k))
                    } else {
                        (!espera).then_some(Err(Errno::EAGAIN))
                    }
                });
                match puesto {
                    Ok(k) => {
                        dado += k;
                        hechos += k;
                        self.cola.despertar(ev::LECTURA);
                    }
                    Err(e) => {
                        if e == Errno::EPIPE {
                            romper(h);
                        }
                        return if hechos > 0 { Ok(hechos) } else { Err(e) };
                    }
                }
            }
        }
        Ok(hechos)
    }

    /// Espera a que haya datos; `false` = fin.
    fn esperar_datos(&self, h: &Hilo, espera: bool) -> Res<bool> {
        esperar(h, &[(&self.cola, ev::LECTURA)], None, || {
            let e = self.estado.tomar();
            if e.bytes > 0 {
                Some(Ok(true))
            } else if e.escritores == 0 {
                Some(Ok(false))
            } else {
                (!espera).then_some(Err(Errno::EAGAIN))
            }
        })
    }

    /// Espera a que quepa algo y dice cuánto.
    fn esperar_hueco(&self, h: &Hilo, espera: bool) -> Res<usize> {
        let r = esperar(h, &[(&self.cola, ev::ESCRITURA)], None, || {
            let e = self.estado.tomar();
            if e.lectores == 0 {
                Some(Err(Errno::EPIPE))
            } else if e.libre() > 0 {
                Some(Ok(e.libre()))
            } else {
                (!espera).then_some(Err(Errno::EAGAIN))
            }
        });
        if r == Err(Errno::EPIPE) {
            romper(h);
        }
        r
    }
}

impl Archivo for Extremo {
    fn leer(&self, h: &Hilo, _posicion: u64, d: &mut Destino<'_>, espera: bool) -> Res<usize> {
        self.tubo.leer(h, d, espera)
    }

    fn escribir(&self, h: &Hilo, _posicion: u64, origen: &mut Origen<'_>, espera: bool) -> Res<usize> {
        self.tubo.escribir(h, origen, espera, self.paquetes.load(Ordering::Relaxed))
    }

    fn estado(&self, h: &Hilo) -> Res<Estado> {
        Ok(base::estado_anonimo(h, self.tubo.nodo, modo::TUBERIA))
    }

    fn listo(&self, _h: &Hilo) -> u32 {
        let e = self.tubo.estado.tomar();
        let mut r = 0;
        if self.lee {
            if e.bytes > 0 {
                r |= ev::LECTURA;
            }
            if e.escritores == 0 && self.sin_escritor_desde != Some(e.escritores_abiertos) {
                r |= ev::COLGADO;
            }
        }
        if self.escribe {
            if e.libre() >= ATOMICO {
                r |= ev::ESCRITURA;
            }
            if e.lectores == 0 {
                r |= ev::ERROR;
            }
        }
        r
    }

    fn colas(&self) -> Vec<&Cola> {
        alloc::vec![&self.tubo.cola]
    }

    fn control(&self, h: &Hilo, orden: u32, argumento: u64) -> Res {
        match orden {
            FIONREAD => {
                let n = self.tubo.estado.tomar().bytes;
                usuario::escribir(argumento, &(n.min(i32::MAX as usize) as i32))?;
                Ok(0)
            }
            F_GETPIPE_SZ => Ok(self.tubo.estado.tomar().capacidad as i64),
            F_SETPIPE_SZ => {
                if argumento > 1 << 31 {
                    return Err(Errno::EINVAL);
                }
                let nueva = (argumento as usize).max(ATOMICO).next_power_of_two();
                if nueva > CAPACIDAD_MAXIMA && !h.credenciales().puede(CAP_SYS_RESOURCE) {
                    return Err(Errno::EPERM);
                }
                {
                    let mut e = self.tubo.estado.tomar();
                    if nueva < e.bytes {
                        return Err(Errno::EBUSY);
                    }
                    e.capacidad = nueva;
                }
                self.tubo.cola.despertar(ev::ESCRITURA);
                Ok(nueva as i64)
            }
            _ => Err(Errno::ENOTTY),
        }
    }

    fn banderas(&self, nuevas: u32) {
        self.paquetes.store(nuevas & o::DIRECTO != 0, Ordering::Relaxed);
    }

    fn nombre(&self) -> String {
        alloc::format!("pipe:[{}]", self.tubo.nodo)
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}

pub fn pipe(h: &Hilo, dir: u64, banderas: u32) -> Res {
    if banderas & !(o::CERRAR_AL_EJECUTAR | o::SIN_ESPERAR | o::DIRECTO) != 0 {
        return Err(Errno::EINVAL);
    }
    let tubo = tubo_nuevo(false);
    let lector = Arc::new(Extremo::nuevo(tubo.clone(), true, false, banderas));
    let escritor = Arc::new(Extremo::nuevo(tubo, false, true, banderas));
    let r = base::poner(h, lector, o::SOLO_LEER, banderas)? as i32;
    let tabla = h.descriptores();
    let w = match base::poner(h, escritor, o::SOLO_ESCRIBIR, banderas) {
        Ok(w) => w as i32,
        Err(e) => {
            // Recién puesto: cerrarlo no puede fallar.
            let _ = tabla.cerrar(h, r);
            return Err(e);
        }
    };
    if let Err(e) = usuario::escribir(dir, &[r, w]) {
        let _ = tabla.cerrar(h, r);
        let _ = tabla.cerrar(h, w);
        return Err(e);
    }
    Ok(0)
}

/// Abre una tubería con nombre: la de ese `(aparato, nodo)`, creada si nadie la
/// tiene abierta. Espera al otro lado como manda POSIX.
pub fn abrir_fifo(h: &Hilo, aparato: u64, nodo: u64, banderas: u32) -> Res<Arc<dyn Archivo>> {
    let tubo = {
        let mut fifos = FIFOS.tomar();
        fifos.retain(|_, t| t.strong_count() > 0);
        match fifos.get(&(aparato, nodo)).and_then(Weak::upgrade) {
            Some(t) => t,
            None => {
                let t = tubo_nuevo(true);
                fifos.insert((aparato, nodo), Arc::downgrade(&t));
                t
            }
        }
    };
    abrir_extremo(h, tubo, banderas)
}

/// Reabrir una tubería por `/proc/self/fd/N` (o `/dev/stdin`): otro extremo del
/// mismo tubo. `None` si `a` no es una tubería.
pub fn reabrir_tubo(h: &Hilo, a: &dyn Archivo, banderas: u32) -> Option<Res<Arc<dyn Archivo>>> {
    let e = a.como_cualquiera().downcast_ref::<Extremo>()?;
    Some(abrir_extremo(h, e.tubo.clone(), banderas))
}

fn abrir_extremo(h: &Hilo, tubo: Arc<Tubo>, banderas: u32) -> Res<Arc<dyn Archivo>> {
    let acceso = banderas & o::MODO;
    let lee = acceso != o::SOLO_ESCRIBIR;
    let escribe = acceso != o::SOLO_LEER;
    let espera = banderas & o::SIN_ESPERAR == 0;
    let (lectores, escritores) = {
        let e = tubo.estado.tomar();
        if tubo.con_nombre && !lee && !espera && e.lectores == 0 {
            return Err(Errno::ENXIO);
        }
        (e.lectores_abiertos, e.escritores_abiertos)
    };
    let extremo = Extremo::nuevo(tubo.clone(), lee, escribe, banderas);
    if tubo.con_nombre && espera && !(lee && escribe) {
        esperar(h, &[(&tubo.cola, ev::TODOS)], None, || {
            let e = tubo.estado.tomar();
            let llego = if lee {
                e.escritores > 0 || e.escritores_abiertos != escritores
            } else {
                e.lectores > 0 || e.lectores_abiertos != lectores
            };
            llego.then_some(Ok(()))
        })?;
    }
    Ok(Arc::new(extremo))
}

fn extremo(a: &Abierto) -> Option<&Extremo> {
    a.archivo.como_cualquiera().downcast_ref::<Extremo>()
}

/// Posición de `splice`: la dada en `dir` o la del abierto.
fn leer_desplazamiento(a: &Abierto, dir: u64) -> Res<Option<u64>> {
    if dir == 0 {
        return Ok(None);
    }
    if !a.archivo.posicionable() {
        return Err(Errno::ESPIPE);
    }
    u64::try_from(usuario::leer::<i64>(dir)?).map(Some).map_err(|_| Errno::EINVAL)
}

pub fn splice(h: &Hilo, fd_de: i32, pos_de: u64, fd_a: i32, pos_a: u64, largo: u64, banderas: u32) -> Res {
    if banderas & !0xf != 0 {
        return Err(Errno::EINVAL);
    }
    let de = base::abierto(h, fd_de)?;
    let a = base::abierto(h, fd_a)?;
    if !de.puede_leer() || !a.puede_escribir() {
        return Err(Errno::EBADF);
    }
    let largo = usize::try_from(largo).unwrap_or(usize::MAX).min(usuario::MAXIMO_TRANSFERENCIA);
    let sin_espera = banderas & SIN_ESPERAR_SPLICE != 0;
    match (extremo(&de), extremo(&a)) {
        (Some(e), Some(s)) => {
            if pos_de != 0 || pos_a != 0 {
                return Err(Errno::ESPIPE);
            }
            if Arc::ptr_eq(&e.tubo, &s.tubo) {
                return Err(Errno::EINVAL);
            }
            if largo == 0 || !e.tubo.esperar_datos(h, !sin_espera && de.espera())? {
                return Ok(0);
            }
            let hueco = s.tubo.esperar_hueco(h, !sin_espera && a.espera())?;
            let mut hechos = 0;
            while hechos < largo.min(hueco) {
                let (datos, paquete) = e.tubo.estado.tomar().sacar(largo.min(hueco) - hechos)?;
                if datos.is_empty() {
                    break;
                }
                hechos += datos.len();
                s.tubo.estado.tomar().meter(&datos, paquete)?;
            }
            e.tubo.cola.despertar(ev::ESCRITURA);
            s.tubo.cola.despertar(ev::LECTURA);
            Ok(hechos as i64)
        }
        (Some(e), None) => {
            if pos_de != 0 {
                return Err(Errno::ESPIPE);
            }
            if a.banderas() & o::AGREGAR != 0 {
                return Err(Errno::EINVAL);
            }
            let dado = leer_desplazamiento(&a, pos_a)?;
            if largo == 0 || !e.tubo.esperar_datos(h, !sin_espera && de.espera())? {
                return Ok(0);
            }
            let (datos, paquete) = e.tubo.estado.tomar().sacar(largo.min(CAPACIDAD_MAXIMA))?;
            let espera = !sin_espera && a.espera();
            let escrito = if !a.archivo.posicionable() {
                a.archivo.escribir(h, 0, &mut Origen::propia(&datos), espera)
            } else if let Some(p) = dado {
                a.archivo.escribir(h, p, &mut Origen::propia(&datos), espera)
            } else {
                let mut p = a.posicion.tomar();
                let r = a.archivo.escribir(h, *p, &mut Origen::propia(&datos), espera);
                if let Ok(n) = r {
                    *p += n as u64;
                }
                r
            };
            let n = *escrito.as_ref().unwrap_or(&0);
            if n < datos.len() {
                e.tubo.estado.tomar().devolver(datos[n..].to_vec(), paquete);
            }
            e.tubo.cola.despertar(ev::ESCRITURA);
            let n = escrito?;
            if let Some(p) = dado {
                usuario::escribir(pos_a, &((p + n as u64) as i64))?;
            }
            Ok(n as i64)
        }
        (None, Some(s)) => {
            if pos_a != 0 {
                return Err(Errno::ESPIPE);
            }
            let dado = leer_desplazamiento(&de, pos_de)?;
            if largo == 0 {
                return Ok(0);
            }
            let hueco = s.tubo.esperar_hueco(h, !sin_espera && a.espera())?;
            let tope = largo.min(hueco).min(CAPACIDAD_MAXIMA);
            let mut datos = Vec::new();
            datos.try_reserve_exact(tope).map_err(|_| Errno::ENOMEM)?;
            let espera = !sin_espera && de.espera();
            let mut destino = Destino::propia(&mut datos, tope);
            let n = if !de.archivo.posicionable() {
                de.archivo.leer(h, 0, &mut destino, espera)?
            } else if let Some(p) = dado {
                de.archivo.leer(h, p, &mut destino, espera)?
            } else {
                let mut p = de.posicion.tomar();
                let n = de.archivo.leer(h, *p, &mut destino, espera)?;
                *p += n as u64;
                n
            };
            if !datos.is_empty() {
                // Ya salieron del origen: entran aunque otro haya llenado el hueco.
                s.tubo.estado.tomar().meter(&datos, false)?;
                s.tubo.cola.despertar(ev::LECTURA);
            }
            if let Some(p) = dado {
                usuario::escribir(pos_de, &((p + n as u64) as i64))?;
            }
            Ok(n as i64)
        }
        (None, None) => Err(Errno::EINVAL),
    }
}

pub fn tee(h: &Hilo, fd_de: i32, fd_a: i32, largo: u64, banderas: u32) -> Res {
    if banderas & !0xf != 0 {
        return Err(Errno::EINVAL);
    }
    let de = base::abierto(h, fd_de)?;
    let a = base::abierto(h, fd_a)?;
    if !de.puede_leer() || !a.puede_escribir() {
        return Err(Errno::EBADF);
    }
    let (Some(e), Some(s)) = (extremo(&de), extremo(&a)) else { return Err(Errno::EINVAL) };
    if Arc::ptr_eq(&e.tubo, &s.tubo) {
        return Err(Errno::EINVAL);
    }
    let sin_espera = banderas & SIN_ESPERAR_SPLICE != 0;
    if largo == 0 || !e.tubo.esperar_datos(h, !sin_espera && de.espera())? {
        return Ok(0);
    }
    let hueco = s.tubo.esperar_hueco(h, !sin_espera && a.espera())?;
    let copia = e.tubo.estado.tomar().copiar(usize::try_from(largo).unwrap_or(usize::MAX).min(hueco));
    let mut hechos = 0;
    {
        let mut destino = s.tubo.estado.tomar();
        for (datos, paquete) in &copia {
            destino.meter(datos, *paquete)?;
            hechos += datos.len();
        }
    }
    s.tubo.cola.despertar(ev::LECTURA);
    Ok(hechos as i64)
}

pub fn vmsplice(h: &Hilo, fd: i32, iov: u64, cuantos: u64, banderas: u32) -> Res {
    if banderas & !0xf != 0 {
        return Err(Errno::EINVAL);
    }
    let a = base::abierto(h, fd)?;
    let e = extremo(&a).ok_or(Errno::EBADF)?;
    let tramos = usuario::leer_iovec(iov, usize::try_from(cuantos).map_err(|_| Errno::EINVAL)?)?;
    let espera = banderas & SIN_ESPERAR_SPLICE == 0 && a.espera();
    let n = if a.puede_escribir() {
        let paquete = e.paquetes.load(Ordering::Relaxed);
        e.tubo.escribir(h, &mut Origen::tramos(&tramos), espera, paquete)?
    } else {
        e.tubo.leer(h, &mut Destino::tramos(&tramos), espera)?
    };
    Ok(n as i64)
}
