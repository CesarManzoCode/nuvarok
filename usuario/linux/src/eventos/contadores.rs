//! `eventfd`, `timerfd` y `signalfd`.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::Any;

use biblioteca as nv;
use nv::sinc::Mutex;
use nv::{Temporizador, interfaz};

use super::base::{self, NS};
use crate::archivo::{Archivo, Estado, o};
use crate::errno::{Errno, Res};
use crate::espera::{Cola, esperar, ev};
use crate::hilo::Hilo;
use crate::reactor::{self, Observacion, Observador};
use crate::senales::{Conjunto, Info, codigo, num};
use crate::usuario::{self, Destino, Origen};

const TOPE: u64 = u64::MAX - 1;

/// Lee el número de 8 bytes que escribe un programa.
fn sacar_u64(o: &mut Origen<'_>) -> Res<u64> {
    if o.restante() < 8 {
        return Err(Errno::EINVAL);
    }
    let mut b = [0u8; 8];
    if o.sacar(&mut b)? < 8 {
        return Err(Errno::EFAULT);
    }
    Ok(u64::from_le_bytes(b))
}

pub struct EventFd {
    cuenta: Mutex<u64>,
    cola: Cola,
    semaforo: bool,
}

impl EventFd {
    /// Suma sin dormir (lo usa AIO con `IOCB_FLAG_RESFD`).
    pub fn sumar(&self, n: u64) {
        {
            let mut c = self.cuenta.tomar();
            *c = c.saturating_add(n).min(TOPE);
        }
        self.cola.despertar(ev::LECTURA);
    }
}

impl Archivo for EventFd {
    fn leer(&self, h: &Hilo, _p: u64, d: &mut Destino<'_>, espera: bool) -> Res<usize> {
        if d.restante() < 8 {
            return Err(Errno::EINVAL);
        }
        let v = esperar(h, &[(&self.cola, ev::LECTURA)], None, || {
            let mut c = self.cuenta.tomar();
            if *c == 0 {
                return (!espera).then_some(Err(Errno::EAGAIN));
            }
            let v = if self.semaforo { 1 } else { *c };
            *c -= v;
            Some(Ok(v))
        })?;
        self.cola.despertar(ev::ESCRITURA);
        d.poner(&v.to_le_bytes())
    }

    fn escribir(&self, h: &Hilo, _p: u64, origen: &mut Origen<'_>, espera: bool) -> Res<usize> {
        let n = sacar_u64(origen)?;
        if n == u64::MAX {
            return Err(Errno::EINVAL);
        }
        esperar(h, &[(&self.cola, ev::ESCRITURA)], None, || {
            let mut c = self.cuenta.tomar();
            if n > TOPE - *c {
                return (!espera).then_some(Err(Errno::EAGAIN));
            }
            *c += n;
            Some(Ok(()))
        })?;
        self.cola.despertar(ev::LECTURA);
        Ok(8)
    }

    fn estado(&self, h: &Hilo) -> Res<Estado> {
        Ok(base::estado_sin_tipo(h))
    }

    fn listo(&self, _h: &Hilo) -> u32 {
        let c = *self.cuenta.tomar();
        let mut r = 0;
        if c > 0 {
            r |= ev::LECTURA;
        }
        if c < TOPE {
            r |= ev::ESCRITURA;
        }
        r
    }

    fn colas(&self) -> Vec<&Cola> {
        alloc::vec![&self.cola]
    }

    fn nombre(&self) -> String {
        base::nombre_anonimo("[eventfd]")
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}

pub fn eventfd(h: &Hilo, inicial: u32, banderas: u32) -> Res {
    const SEMAFORO: u32 = 1;
    if banderas & !(SEMAFORO | o::CERRAR_AL_EJECUTAR | o::SIN_ESPERAR) != 0 {
        return Err(Errno::EINVAL);
    }
    let e = EventFd { cuenta: Mutex::new(inicial.into()), cola: Cola::nueva(), semaforo: banderas & SEMAFORO != 0 };
    base::poner(h, Arc::new(e), o::LEER_ESCRIBIR, banderas)
}

const RELOJ_REAL: i32 = 0;
const RELOJ_MONOTONO: i32 = 1;
const RELOJ_ARRANQUE: i32 = 7;
const RELOJ_REAL_ALARMA: i32 = 8;
const RELOJ_ARRANQUE_ALARMA: i32 = 9;
const ABSOLUTO: u32 = 1;
const CORTAR_SI_CAMBIA: u32 = 2;
/// Cuánto tiene que saltar la hora de pared para contarlo como un cambio: el
/// ajuste fino la mueve mucho menos.
const SALTO: i64 = NS / 2;

fn desfase() -> i64 {
    nv::tiempo::pared() - nv::tiempo::monotonico()
}

#[derive(Default)]
struct Marcha {
    /// Próximo vencimiento, en el reloj que diga `de_pared`.
    proximo: Option<i64>,
    intervalo: i64,
    de_pared: bool,
    cortar: bool,
    desfase: i64,
    cortado: bool,
    vencimientos: u64,
    /// Cuántos vencimientos se habían avisado ya.
    avisados: u64,
}

impl Marcha {
    fn ahora(&self) -> i64 {
        if self.de_pared { nv::tiempo::pared() } else { nv::tiempo::monotonico() }
    }

    fn actualizar(&mut self) {
        if self.cortar && (desfase() - self.desfase).abs() > SALTO {
            self.desfase = desfase();
            self.cortado = true;
        }
        let ahora = self.ahora();
        let Some(p) = self.proximo else { return };
        if ahora < p {
            return;
        }
        if self.intervalo == 0 {
            self.vencimientos = self.vencimientos.saturating_add(1);
            self.proximo = None;
        } else {
            let n = (ahora - p) / self.intervalo + 1;
            self.vencimientos = self.vencimientos.saturating_add(n as u64);
            self.proximo = Some(p.saturating_add(n.saturating_mul(self.intervalo)));
        }
    }

    /// Cuándo hay que volver a mirar, en el reloj monotónico.
    fn despertador(&self) -> Option<i64> {
        let p = self.proximo?;
        let ahora = nv::tiempo::monotonico();
        let en = if self.de_pared {
            // La hora puede saltar: se mira al menos cada segundo.
            ahora.saturating_add((p - nv::tiempo::pared()).clamp(0, NS))
        } else {
            p
        };
        Some(if self.cortar { en.min(ahora.saturating_add(NS)) } else { en })
    }
}

struct Reloj {
    base: i32,
    marcha: Mutex<Marcha>,
    cola: Cola,
    temporizador: Temporizador,
}

impl Reloj {
    fn armar(&self, m: &Marcha) {
        let r = match m.despertador() {
            Some(t) => self.temporizador.armar(t, 0),
            None => self.temporizador.cancelar(),
        };
        if let Err(e) = r {
            nv::eprintln!("linux: no se pudo armar un timerfd: {} ({:?})", e.nombre(), e);
        }
    }
}

impl Observador for Reloj {
    fn paso(&self, _senales: u32) {
        let despertar = {
            let mut m = self.marcha.tomar();
            m.actualizar();
            self.armar(&m);
            let nuevo = m.vencimientos != m.avisados || m.cortado;
            m.avisados = m.vencimientos;
            nuevo
        };
        if despertar {
            self.cola.despertar(ev::LECTURA);
        }
    }
}

pub struct TimerFd {
    reloj: Arc<Reloj>,
    _observacion: Observacion,
}

impl Archivo for TimerFd {
    fn leer(&self, h: &Hilo, _p: u64, d: &mut Destino<'_>, espera: bool) -> Res<usize> {
        if d.restante() < 8 {
            return Err(Errno::EINVAL);
        }
        let r = &*self.reloj;
        let n = esperar(h, &[(&r.cola, ev::LECTURA)], None, || {
            let mut m = r.marcha.tomar();
            m.actualizar();
            r.armar(&m);
            if m.cortado {
                m.cortado = false;
                return Some(Err(Errno::ECANCELED));
            }
            if m.vencimientos == 0 {
                return (!espera).then_some(Err(Errno::EAGAIN));
            }
            m.avisados = 0;
            Some(Ok(core::mem::take(&mut m.vencimientos)))
        })?;
        d.poner(&n.to_le_bytes())
    }

    fn estado(&self, h: &Hilo) -> Res<Estado> {
        Ok(base::estado_sin_tipo(h))
    }

    fn listo(&self, _h: &Hilo) -> u32 {
        let mut m = self.reloj.marcha.tomar();
        m.actualizar();
        if m.vencimientos > 0 || m.cortado { ev::LECTURA } else { 0 }
    }

    fn colas(&self) -> Vec<&Cola> {
        alloc::vec![&self.reloj.cola]
    }

    fn nombre(&self) -> String {
        base::nombre_anonimo("[timerfd]")
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}

pub fn timerfd_create(h: &Hilo, reloj: i32, banderas: u32) -> Res {
    if banderas & !(o::CERRAR_AL_EJECUTAR | o::SIN_ESPERAR) != 0
        || ![RELOJ_REAL, RELOJ_MONOTONO, RELOJ_ARRANQUE, RELOJ_REAL_ALARMA, RELOJ_ARRANQUE_ALARMA].contains(&reloj)
    {
        return Err(Errno::EINVAL);
    }
    let temporizador = Temporizador::crear()?;
    let r = Arc::new(Reloj { base: reloj, marcha: Mutex::new(Marcha::default()), cola: Cola::nueva(), temporizador });
    let quien: Arc<dyn Observador> = r.clone();
    let observacion = reactor::observar(r.temporizador.manija(), interfaz::senales::VENCIDO, &quien)?;
    base::poner(h, Arc::new(TimerFd { reloj: r, _observacion: observacion }), o::LEER_ESCRIBIR, banderas)
}

/// `itimerspec` de lo que falta.
fn lo_que_falta(m: &Marcha) -> [i64; 4] {
    let resta = m.proximo.map_or(0, |p| (p - m.ahora()).max(1));
    [m.intervalo / NS, m.intervalo % NS, resta / NS, resta % NS]
}

pub fn timerfd_settime(h: &Hilo, fd: i32, banderas: u32, nuevo: u64, viejo: u64) -> Res {
    if banderas & !(ABSOLUTO | CORTAR_SI_CAMBIA) != 0 {
        return Err(Errno::EINVAL);
    }
    let [is, ins, vs, vns] = usuario::leer::<[i64; 4]>(nuevo)?;
    let intervalo = base::ns_de(is, ins)?;
    let valor = base::ns_de(vs, vns)?;
    let a = base::abierto(h, fd)?;
    let r = &*base::como::<TimerFd>(&a)?.reloj;
    let anterior = {
        let mut m = r.marcha.tomar();
        m.actualizar();
        let anterior = lo_que_falta(&m);
        let de_pared = banderas & ABSOLUTO != 0 && matches!(r.base, RELOJ_REAL | RELOJ_REAL_ALARMA);
        let corrido = match r.base {
            RELOJ_REAL | RELOJ_REAL_ALARMA => 0,
            reloj => crate::procesos::espacios::desfase(h, reloj != RELOJ_MONOTONO),
        };
        let proximo = (valor != 0).then(|| {
            if banderas & ABSOLUTO != 0 { valor.saturating_sub(corrido).max(1) } else { nv::tiempo::monotonico().saturating_add(valor) }
        });
        *m = Marcha {
            proximo,
            intervalo,
            de_pared,
            cortar: de_pared && banderas & CORTAR_SI_CAMBIA != 0,
            desfase: desfase(),
            ..Marcha::default()
        };
        r.armar(&m);
        anterior
    };
    // Uno ya vencido (absoluto en el pasado) se ve enseguida.
    r.paso(0);
    if viejo != 0 {
        usuario::escribir(viejo, &anterior)?;
    }
    Ok(0)
}

pub fn timerfd_gettime(h: &Hilo, fd: i32, dir: u64) -> Res {
    let a = base::abierto(h, fd)?;
    let r = &base::como::<TimerFd>(&a)?.reloj;
    let falta = {
        let mut m = r.marcha.tomar();
        m.actualizar();
        lo_que_falta(&m)
    };
    r.paso(0);
    usuario::escribir(dir, &falta)?;
    Ok(0)
}

const LARGO_SIGINFO: usize = 128;

pub struct SenalFd {
    mascara: Mutex<Conjunto>,
}

/// `struct signalfd_siginfo`.
fn siginfo(i: &Info) -> [u8; LARGO_SIGINFO] {
    let mut b = [0u8; LARGO_SIGINFO];
    let mut poner = |en: usize, v: &[u8]| {
        if let Some(t) = b.get_mut(en..en + v.len()) {
            t.copy_from_slice(v);
        }
    };
    let (bajo, alto) = (i.datos[0] as u32, (i.datos[0] >> 32) as u32);
    poner(0, &(i.senal as u32).to_le_bytes());
    poner(4, &i.errno.to_le_bytes());
    poner(8, &i.codigo.to_le_bytes());
    if i.codigo == codigo::RELOJ {
        // tid y desbordes del reloj.
        poner(24, &bajo.to_le_bytes());
        poner(32, &alto.to_le_bytes());
    } else if i.codigo > 0 && i.codigo != codigo::NUCLEO && matches!(i.senal, num::SEGV | num::BUS | num::ILL | num::FPE | num::TRAP) {
        poner(72, &i.datos[0].to_le_bytes());
    } else {
        poner(12, &bajo.to_le_bytes());
        poner(16, &alto.to_le_bytes());
    }
    if i.senal == num::CHLD && i.codigo > 0 {
        poner(40, &(i.datos[1] as u32).to_le_bytes());
    } else {
        poner(44, &(i.datos[1] as u32).to_le_bytes());
        poner(48, &i.datos[1].to_le_bytes());
    }
    b
}

impl Archivo for SenalFd {
    fn leer(&self, h: &Hilo, _p: u64, d: &mut Destino<'_>, espera: bool) -> Res<usize> {
        let caben = d.restante() / LARGO_SIGINFO;
        if caben == 0 {
            return Err(Errno::EINVAL);
        }
        let primera = esperar(h, &[(crate::senales::cola(h), ev::TODOS)], None, || {
            let cuales = *self.mascara.tomar();
            match crate::senales::tomar(h, cuales) {
                Some(i) => Some(Ok(i)),
                None => (!espera).then_some(Err(Errno::EAGAIN)),
            }
        })?;
        let mut dados = d.poner(&siginfo(&primera))?;
        let cuales = *self.mascara.tomar();
        for _ in 1..caben {
            let Some(i) = crate::senales::tomar(h, cuales) else { break };
            dados += d.poner(&siginfo(&i))?;
        }
        Ok(dados)
    }

    fn estado(&self, h: &Hilo) -> Res<Estado> {
        Ok(base::estado_sin_tipo(h))
    }

    fn listo(&self, h: &Hilo) -> u32 {
        let del_hilo = h.senales.tomar().pendientes.conjunto();
        let del_proceso = h.proceso.pendientes.tomar().conjunto();
        if (del_hilo.0 | del_proceso.0) & self.mascara.tomar().0 != 0 { ev::LECTURA } else { 0 }
    }

    fn nombre(&self) -> String {
        base::nombre_anonimo("[signalfd]")
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}

pub fn signalfd(h: &Hilo, fd: i32, dir: u64, largo: u64, banderas: u32) -> Res {
    if banderas & !(o::CERRAR_AL_EJECUTAR | o::SIN_ESPERAR) != 0 || largo != 8 {
        return Err(Errno::EINVAL);
    }
    let mascara = Conjunto(usuario::leer::<u64>(dir)?).tapable();
    if fd == -1 {
        return base::poner(h, Arc::new(SenalFd { mascara: Mutex::new(mascara) }), o::LEER_ESCRIBIR, banderas);
    }
    let a = base::abierto(h, fd)?;
    *base::como::<SenalFd>(&a)?.mascara.tomar() = mascara;
    // Puede haber pendientes de las nuevas.
    crate::senales::cola(h).despertar(ev::LECTURA);
    Ok(i64::from(fd))
}
