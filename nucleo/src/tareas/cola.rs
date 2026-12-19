//! Cola de listos de una CPU (I-010, secciones 2 a 4).
//!
//! Tres estructuras, en orden estricto de elección:
//! 1. **Tiempo real**: 64 listas FIFO, una por nivel, y un mapa de bits de
//!    niveles con hilos (búsqueda del mayor en O(1)).
//! 2. **Justa** (Normal y Lotes): EEVDF sobre el árbol aumentado de `arbol`.
//! 3. **Inactiva** (clase Inactivo): otro EEVDF, que solo corre si no hay nada
//!    de las anteriores.
//! Si no hay nada, corre el hilo inactivo de la CPU.
//!
//! # EEVDF
//! Cada hilo lleva su tiempo virtual `v` (avanza `Δt · 1024 / w` mientras
//! corre) y su plazo virtual `plazo = v + rebanada · 1024 / w`. El tiempo
//! virtual de la cola `V` es el promedio ponderado de los `v`; se guarda como
//! `Σ w·(v − v0)` en `i128` y `Σ w` con una base `v0` que solo avanza, así
//! `v ≤ V` (elegible) se prueba sin dividir. Corre el elegible de menor plazo.
//! El hilo en curso no está en el árbol pero sí cuenta en las sumas.
//!
//! Al salir de la cola se guarda el rezago `V − v` acotado a ±2 rebanadas; al
//! entrar se coloca en `v = V − rezago · (W + w) / W`, de modo que conserva su
//! deuda o su crédito. Un hilo nuevo entra con rezago 0 y su primer plazo a
//! media rebanada. **Salida diferida:** un hilo que se duerme con rezago
//! negativo (no elegible) se queda en el árbol, contando en `V`, hasta que la
//! elección lo encuentra elegible; entonces sale con rezago 0. Si despierta
//! antes, sigue donde estaba.
//!
//! # Límite de tiempo real
//! El tiempo real usa como mucho `LIMITE_TIEMPO_REAL_NS` de cada
//! `PERIODO_TIEMPO_REAL_NS` por CPU mientras haya hilos justos esperando; si
//! no hay nadie más, sigue corriendo (no se desperdicia la CPU). Se puede
//! cambiar o quitar con `planificador::fijar_limite_tiempo_real`.
//!
//! Seguridad: todo lo de `Cola` se toca con el candado de su `ColaCpu`; los
//! punteros a hilos que guarda son hilos vivos (los sostiene su referencia de
//! planificación) cuya `Entidad` solo toca esta cola mientras están en ella.

use core::cell::UnsafeCell;
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};

use alloc::sync::Arc;
use comun::llamadas::{Instante, PLAZO_INFINITO};

use super::arbol::{self, Nodo, antes};
use super::hilo::{self, Hilo};
use super::estadistica::{Histograma, Pelt};
use super::prioridad::{self, Banda, Efectivos, NIVELES_TIEMPO_REAL};
use crate::memoria::Espacio;
use crate::reloj::temporizadores::Temporizador;
use crate::sinc::Candado;

/// Periodo del límite de tiempo real (1 s).
pub(super) const PERIODO_TIEMPO_REAL_NS: u64 = 1_000_000_000;
/// Tiempo real por periodo por omisión (950 ms).
pub(super) const LIMITE_TIEMPO_REAL_POR_OMISION_NS: u64 = 950_000_000;

/// Límite vigente de tiempo real por periodo; `u64::MAX` = sin límite.
pub(super) static LIMITE_TIEMPO_REAL_NS: AtomicU64 = AtomicU64::new(LIMITE_TIEMPO_REAL_POR_OMISION_NS);

/// Dónde está un hilo respecto de su cola.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Donde {
    Fuera,
    Justa,
    Inactiva,
    TiempoReal,
    /// Es el hilo en curso de la cola.
    Actual,
}

/// Datos de planificación de un hilo que pertenecen a su cola.
pub(super) struct Entidad {
    // Árbol justo.
    pub izq: Nodo,
    pub der: Nodo,
    pub altura: u8,
    pub min_plazo: u64,
    pub v: u64,
    pub plazo: u64,
    /// Rezago guardado (`V − v`) mientras está fuera de la cola.
    pub vrezago: i64,
    pub peso: u64,
    pub inv: u64,
    // Lista de tiempo real.
    pub rt_sig: Nodo,
    pub rt_ant: Nodo,
    pub donde: Donde,
    /// Dormido pero todavía en el árbol (salida diferida).
    pub diferido: bool,
    /// Nunca estuvo en una cola: primer plazo a media rebanada.
    pub nuevo: bool,
    /// Parámetros con que está en la cola.
    pub efectivos: Efectivos,
    /// Parámetros nuevos para el hilo en curso; se aplican al devolverlo.
    pub pendientes: Option<Efectivos>,
    /// Turno restante del tiempo real rotativo.
    pub restante_rr: u64,
    /// TSC del momento en que quedó listo por un despertar (0 = sin medir).
    pub sello_listo: u64,
    /// TSC del momento en que dejó la CPU por última vez.
    pub ultimo_fin_tsc: u64,
    /// Agotó su rebanada desde la última elección.
    pub agotada: bool,
}

impl Entidad {
    pub(super) fn nueva(efectivos: Efectivos) -> Entidad {
        let peso = u64::from(efectivos.prioridad.peso).max(prioridad::PESO_MINIMO);
        Entidad {
            izq: ptr::null(),
            der: ptr::null(),
            altura: 0,
            min_plazo: 0,
            v: 0,
            plazo: 0,
            vrezago: 0,
            peso,
            inv: prioridad::inverso(peso),
            rt_sig: ptr::null(),
            rt_ant: ptr::null(),
            donde: Donde::Fuera,
            diferido: false,
            nuevo: true,
            efectivos,
            pendientes: None,
            restante_rr: 0,
            sello_listo: 0,
            ultimo_fin_tsc: 0,
            agotada: false,
        }
    }

    /// Carga parámetros nuevos (solo fuera de la cola).
    pub(super) fn cargar(&mut self, efectivos: Efectivos) {
        self.efectivos = efectivos;
        self.peso = u64::from(efectivos.prioridad.peso).clamp(prioridad::PESO_MINIMO, prioridad::PESO_MAXIMO);
        self.inv = prioridad::inverso(self.peso);
    }

    fn banda(&self) -> Banda {
        self.efectivos.prioridad.banda
    }

    /// Peso con que cuenta en la carga de la CPU.
    fn peso_carga(&self) -> u64 {
        match self.banda() {
            Banda::TiempoReal => u64::from(prioridad::PESOS[0]),
            Banda::Justa => self.peso,
            Banda::Inactiva => prioridad::PESO_MINIMO,
        }
    }
}

#[inline]
fn ent<'a>(h: Nodo) -> &'a mut Entidad {
    // SEGURIDAD: contrato del módulo: `h` es un hilo vivo de esta cola y el
    // candado de la cola está tomado; nadie más tiene una referencia a su
    // `Entidad` mientras dura esta.
    unsafe { &mut *Hilo::entidad(h) }
}

/// Datos de cola de un hilo, para el planificador.
///
/// # Seguridad
/// Con el candado de la cola del hilo tomado (o con el hilo fuera de toda
/// cola y su `planif` tomado), sin otra referencia viva a su entidad.
#[inline]
pub(super) unsafe fn entidad_de<'a>(h: Nodo) -> &'a mut Entidad {
    // SEGURIDAD: lo exige la función.
    unsafe { &mut *Hilo::entidad(h) }
}

#[inline]
fn hilo<'a>(h: Nodo) -> &'a Hilo {
    // SEGURIDAD: hilo vivo (contrato del módulo).
    unsafe { &*h }
}

/// Una instancia de EEVDF (árbol + sumas del promedio).
pub(super) struct Eevdf {
    raiz: Nodo,
    v0: u64,
    suma_wk: i128,
    suma_w: u64,
}

impl Eevdf {
    const fn nueva() -> Eevdf {
        Eevdf { raiz: ptr::null(), v0: 0, suma_wk: 0, suma_w: 0 }
    }

    fn clave(&self, v: u64) -> i128 {
        i128::from(v.wrapping_sub(self.v0) as i64)
    }

    fn sumar(&mut self, peso: u64, v: u64) {
        self.suma_w += peso;
        self.suma_wk += i128::from(peso) * self.clave(v);
    }

    fn restar(&mut self, peso: u64, v: u64) {
        self.suma_w -= peso;
        self.suma_wk -= i128::from(peso) * self.clave(v);
    }

    /// Tiempo virtual de la cola `V`.
    pub(super) fn promedio(&self) -> u64 {
        if self.suma_w == 0 {
            return self.v0;
        }
        let desplazamiento = self.suma_wk / i128::from(self.suma_w);
        self.v0.wrapping_add(desplazamiento as i64 as u64)
    }

    /// `v ≤ V` sin dividir.
    pub(super) fn elegible(&self, v: u64) -> bool {
        self.clave(v) * i128::from(self.suma_w) <= self.suma_wk
    }

    fn avanzar(&mut self, peso: u64, dv: u64) {
        self.suma_wk += i128::from(peso) * i128::from(dv);
    }

    fn meter(&mut self, h: Nodo) {
        // SEGURIDAD: contrato del módulo; `h` no está en el árbol.
        self.raiz = unsafe { arbol::insertar(self.raiz, h) };
    }

    fn sacar(&mut self, h: Nodo) {
        // SEGURIDAD: contrato del módulo; `h` está en el árbol.
        self.raiz = unsafe { arbol::quitar(self.raiz, h) };
    }

    fn vacia(&self) -> bool {
        self.raiz.is_null()
    }

    /// Avanza `v0` al menor `v` que cuenta (solo hacia adelante).
    fn normalizar(&mut self, actual: Option<u64>) {
        // SEGURIDAD: contrato del módulo.
        let minimo = unsafe { arbol::minimo(self.raiz) };
        let del_arbol = (!minimo.is_null()).then(|| ent(minimo).v);
        let candidato = match (del_arbol, actual) {
            (Some(a), Some(b)) => {
                if antes(a, b) {
                    a
                } else {
                    b
                }
            }
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => return,
        };
        if antes(self.v0, candidato) {
            let delta = candidato.wrapping_sub(self.v0);
            self.suma_wk -= i128::from(self.suma_w) * i128::from(delta);
            self.v0 = candidato;
        }
    }

    /// Coloca una entidad que entra: `v` según su rezago y plazo nuevo.
    fn colocar(&self, en: &mut Entidad) {
        let promedio = self.promedio();
        let mut rezago = i128::from(en.vrezago);
        if self.suma_w > 0 {
            rezago = rezago * i128::from(self.suma_w + en.peso) / i128::from(self.suma_w);
        }
        let rezago = rezago.clamp(i128::from(i64::MIN / 4), i128::from(i64::MAX / 4)) as i64;
        en.v = promedio.wrapping_sub(rezago as u64);
        let rebanada = prioridad::a_virtual(en.efectivos.rebanada_ns, en.inv);
        en.plazo = en.v.wrapping_add(if en.nuevo { rebanada / 2 } else { rebanada });
        en.nuevo = false;
        en.agotada = false;
    }

    /// Guarda el rezago de una entidad que sale, acotado a ±2 rebanadas.
    fn guardar_rezago(&self, en: &mut Entidad) {
        let limite = prioridad::a_virtual(en.efectivos.rebanada_ns.saturating_mul(2), en.inv).min(i64::MAX as u64) as i64;
        let rezago = self.promedio().wrapping_sub(en.v) as i64;
        en.vrezago = rezago.clamp(-limite, limite);
    }
}

/// Listas de tiempo real por nivel.
pub(super) struct ColaRt {
    mapa: u64,
    primero: [Nodo; NIVELES_TIEMPO_REAL],
    ultimo: [Nodo; NIVELES_TIEMPO_REAL],
}

impl ColaRt {
    const fn nueva() -> ColaRt {
        ColaRt { mapa: 0, primero: [ptr::null(); NIVELES_TIEMPO_REAL], ultimo: [ptr::null(); NIVELES_TIEMPO_REAL] }
    }

    fn meter(&mut self, h: Nodo, al_principio: bool) {
        let nivel = usize::from(ent(h).efectivos.prioridad.nivel);
        let en = ent(h);
        if self.primero[nivel].is_null() {
            en.rt_sig = ptr::null();
            en.rt_ant = ptr::null();
            self.primero[nivel] = h;
            self.ultimo[nivel] = h;
        } else if al_principio {
            let viejo = self.primero[nivel];
            en.rt_ant = ptr::null();
            en.rt_sig = viejo;
            ent(viejo).rt_ant = h;
            self.primero[nivel] = h;
        } else {
            let viejo = self.ultimo[nivel];
            en.rt_sig = ptr::null();
            en.rt_ant = viejo;
            ent(viejo).rt_sig = h;
            self.ultimo[nivel] = h;
        }
        self.mapa |= 1 << nivel;
    }

    fn sacar(&mut self, h: Nodo) {
        let nivel = usize::from(ent(h).efectivos.prioridad.nivel);
        let (sig, ant) = (ent(h).rt_sig, ent(h).rt_ant);
        if ant.is_null() {
            self.primero[nivel] = sig;
        } else {
            ent(ant).rt_sig = sig;
        }
        if sig.is_null() {
            self.ultimo[nivel] = ant;
        } else {
            ent(sig).rt_ant = ant;
        }
        ent(h).rt_sig = ptr::null();
        ent(h).rt_ant = ptr::null();
        if self.primero[nivel].is_null() {
            self.mapa &= !(1 << nivel);
        }
    }

    fn mejor(&self) -> Nodo {
        if self.mapa == 0 {
            return ptr::null();
        }
        self.primero[63 - self.mapa.leading_zeros() as usize]
    }

    fn hay_en_nivel(&self, nivel: u8) -> bool {
        self.mapa & (1 << nivel) != 0
    }
}

/// Estado de la cola protegido por su candado.
pub(super) struct Cola {
    pub actual: Nodo,
    pub inactivo: Nodo,
    justa: Eevdf,
    baja: Eevdf,
    rt: ColaRt,
    /// Hilos listos de tiempo real (sin contar el actual).
    pub listos_rt: u32,
    /// Hilos listos justos e inactivos no diferidos (sin contar el actual).
    pub listos_justos: u32,
    /// TSC de la última contabilidad del planificador.
    marca: u64,
    /// Instante (ns) de la última contabilidad.
    ahora_ns: u64,
    rt_inicio_ns: u64,
    rt_consumido_ns: u64,
    util: Pelt,
    carga: Pelt,
    /// Suma de los pesos de carga de lo ejecutable (listos y el actual).
    peso_ejecutable: u64,
    /// Plazo para el que está armado el temporizador de reparto.
    pub reparto: Instante,
    pub proximo_equilibrio_ns: u64,
    pub intervalo_equilibrio_ns: u64,
}

// SEGURIDAD: los punteros a hilos de la cola solo se usan con su candado
// tomado (contrato del módulo); mover la `Cola` entre CPU no comparte nada.
unsafe impl Send for Cola {}

/// Intervalo inicial y máximo del equilibrio periódico.
pub(super) const EQUILIBRIO_MINIMO_NS: u64 = 4_000_000;
pub(super) const EQUILIBRIO_MAXIMO_NS: u64 = 64_000_000;

impl Cola {
    const fn nueva() -> Cola {
        Cola {
            actual: ptr::null(),
            inactivo: ptr::null(),
            justa: Eevdf::nueva(),
            baja: Eevdf::nueva(),
            rt: ColaRt::nueva(),
            listos_rt: 0,
            listos_justos: 0,
            marca: 0,
            ahora_ns: 0,
            rt_inicio_ns: 0,
            rt_consumido_ns: 0,
            util: Pelt::nuevo(),
            carga: Pelt::nuevo(),
            peso_ejecutable: 0,
            reparto: PLAZO_INFINITO,
            proximo_equilibrio_ns: 0,
            intervalo_equilibrio_ns: EQUILIBRIO_MINIMO_NS,
        }
    }

    pub(super) fn listos(&self) -> u32 {
        self.listos_rt + self.listos_justos
    }

    fn eevdf(&mut self, banda: Banda) -> &mut Eevdf {
        if banda == Banda::Inactiva { &mut self.baja } else { &mut self.justa }
    }

    fn ocupada(&self) -> bool {
        !self.actual.is_null() && self.actual != self.inactivo
    }

    /// Contabilidad del hilo en curso hasta `ahora_tsc`: tiempo virtual,
    /// tiempo real consumido, turno rotativo, promedios y cobro al grupo.
    /// Devuelve los ns contados.
    pub(super) fn actualizar(&mut self, cc: &ColaCpu, ahora_tsc: u64) -> u64 {
        let delta_tsc = ahora_tsc.wrapping_sub(self.marca);
        if self.marca == 0 || (delta_tsc as i64) <= 0 {
            self.marca = ahora_tsc;
            return 0;
        }
        self.marca = ahora_tsc;
        let delta = crate::reloj::tsc_a_ns(delta_tsc);
        let ahora_ns = crate::reloj::instante_de_tsc(ahora_tsc).max(0) as u64;
        self.ahora_ns = ahora_ns;
        let ocupada = self.ocupada();
        self.util.actualizar(ahora_ns, if ocupada { 1024 } else { 0 });
        self.carga.actualizar(ahora_ns, self.peso_ejecutable);
        cc.utilizacion.store(self.util.promedio() as u32, Ordering::Relaxed);
        cc.util_desde_ns.store(self.util.ultimo(), Ordering::Relaxed);
        cc.util_ocupada.store(ocupada, Ordering::Relaxed);
        cc.carga.store(self.carga.promedio(), Ordering::Relaxed);
        if !ocupada || delta == 0 {
            return delta;
        }
        let actual = self.actual;
        let en = ent(actual);
        match en.banda() {
            Banda::TiempoReal => {
                if ahora_ns >= self.rt_inicio_ns.saturating_add(PERIODO_TIEMPO_REAL_NS) {
                    self.rt_inicio_ns = ahora_ns;
                    self.rt_consumido_ns = 0;
                }
                self.rt_consumido_ns = self.rt_consumido_ns.saturating_add(delta);
                if en.efectivos.rotativo {
                    en.restante_rr = en.restante_rr.saturating_sub(delta);
                    if en.restante_rr == 0 {
                        en.agotada = true;
                    }
                }
            }
            banda => {
                let dv = prioridad::a_virtual(delta, en.inv);
                en.v = en.v.wrapping_add(dv);
                let peso = en.peso;
                let rebanada = en.efectivos.rebanada_ns;
                let ev = self.eevdf(banda);
                ev.avanzar(peso, dv);
                let en = ent(actual);
                if !antes(en.v, en.plazo) {
                    en.plazo = en.v.wrapping_add(prioridad::a_virtual(rebanada, en.inv));
                    en.agotada = true;
                }
                let v = en.v;
                self.eevdf(banda).normalizar(Some(v));
            }
        }
        hilo(actual).proceso().grupo().cobrar_cpu(delta, ahora_ns);
        delta
    }

    /// Fin del periodo de tiempo real en curso (ns).
    fn fin_periodo_tiempo_real(&self) -> u64 {
        self.rt_inicio_ns.saturating_add(PERIODO_TIEMPO_REAL_NS)
    }

    /// El tiempo real está limitado ahora en esta CPU (y hay justos esperando).
    fn tiempo_real_limitado(&self) -> bool {
        let limite = LIMITE_TIEMPO_REAL_NS.load(Ordering::Relaxed);
        limite < PERIODO_TIEMPO_REAL_NS
            && self.listos_justos > 0
            && self.ahora_ns < self.fin_periodo_tiempo_real()
            && self.rt_consumido_ns >= limite
    }

    /// Ns de tiempo real que quedan en el periodo, si el límite aplica.
    fn tiempo_real_restante(&self) -> Option<u64> {
        let limite = LIMITE_TIEMPO_REAL_NS.load(Ordering::Relaxed);
        (limite < PERIODO_TIEMPO_REAL_NS && self.listos_justos > 0)
            .then(|| limite.saturating_sub(self.rt_consumido_ns))
    }

    /// Mete un hilo listo (que no está en ninguna cola). Sus parámetros ya
    /// están cargados en la entidad.
    pub(super) fn encolar(&mut self, h: Nodo, ahora_tsc: u64, por_despertar: bool) {
        let en = ent(h);
        assert!(en.donde == Donde::Fuera, "tareas: se encoló un hilo que ya está en una cola");
        en.diferido = false;
        en.agotada = false;
        en.sello_listo = if por_despertar { ahora_tsc } else { 0 };
        let banda = en.banda();
        match banda {
            Banda::TiempoReal => {
                en.donde = Donde::TiempoReal;
                if en.efectivos.rotativo && en.restante_rr == 0 {
                    en.restante_rr = en.efectivos.rebanada_ns;
                }
                self.rt.meter(h, false);
                self.listos_rt += 1;
            }
            banda => {
                en.donde = if banda == Banda::Inactiva { Donde::Inactiva } else { Donde::Justa };
                let ev = self.eevdf(banda);
                ev.colocar(ent(h));
                let (peso, v) = (ent(h).peso, ent(h).v);
                ev.sumar(peso, v);
                ev.meter(h);
                ev.normalizar(None);
                self.listos_justos += 1;
            }
        }
        self.peso_ejecutable += ent(h).peso_carga();
        hilo(h).en_cola.store(true, Ordering::Release);
        hilo(h).fijar_estado(hilo::estado::LISTO);
    }

    /// Saca un hilo encolado (no el actual), diferido o no.
    pub(super) fn desencolar(&mut self, h: Nodo) {
        let en = ent(h);
        match en.donde {
            Donde::TiempoReal => {
                self.rt.sacar(h);
                self.listos_rt -= 1;
                self.peso_ejecutable -= ent(h).peso_carga();
            }
            Donde::Justa | Donde::Inactiva => {
                let banda = en.banda();
                let diferido = en.diferido;
                let ev = self.eevdf(banda);
                if diferido {
                    ent(h).vrezago = 0;
                } else {
                    ev.guardar_rezago(ent(h));
                }
                ev.sacar(h);
                let (peso, v) = (ent(h).peso, ent(h).v);
                ev.restar(peso, v);
                ev.normalizar(None);
                if !diferido {
                    self.listos_justos -= 1;
                    self.peso_ejecutable -= ent(h).peso_carga();
                }
            }
            Donde::Fuera | Donde::Actual => panic!("tareas: se desencoló un hilo que no está encolado"),
        }
        let en = ent(h);
        en.donde = Donde::Fuera;
        en.diferido = false;
        hilo(h).en_cola.store(false, Ordering::Release);
    }

    /// Hace actual a un hilo encolado (no diferido).
    fn tomar(&mut self, h: Nodo) {
        let en = ent(h);
        match en.donde {
            Donde::TiempoReal => {
                self.rt.sacar(h);
                self.listos_rt -= 1;
            }
            Donde::Justa | Donde::Inactiva => {
                let banda = en.banda();
                self.eevdf(banda).sacar(h);
                self.listos_justos -= 1;
            }
            Donde::Fuera | Donde::Actual => panic!("tareas: se eligió un hilo que no está encolado"),
        }
        let en = ent(h);
        en.donde = Donde::Actual;
        en.agotada = false;
        if en.efectivos.rotativo && en.restante_rr == 0 {
            en.restante_rr = en.efectivos.rebanada_ns;
        }
        self.actual = h;
        hilo(h).fijar_estado(hilo::estado::CORRIENDO);
        hilo(h).en_cpu.store(true, Ordering::Release);
    }

    /// Saca de la cuenta al hilo en curso (que deja de ser ejecutable aquí).
    fn retirar_actual(&mut self, h: Nodo) {
        let en = ent(h);
        assert!(en.donde == Donde::Actual, "tareas: se retiró un hilo que no es el actual");
        let banda = en.banda();
        if banda != Banda::TiempoReal {
            let ev = self.eevdf(banda);
            ev.guardar_rezago(ent(h));
            let (peso, v) = (ent(h).peso, ent(h).v);
            ev.restar(peso, v);
            ev.normalizar(None);
        }
        self.peso_ejecutable -= ent(h).peso_carga();
        ent(h).donde = Donde::Fuera;
        hilo(h).en_cola.store(false, Ordering::Release);
    }

    /// Devuelve a la cola al hilo en curso, que sigue ejecutable. `ceder`
    /// lo manda detrás de sus iguales.
    pub(super) fn devolver_actual(&mut self, h: Nodo, ahora_tsc: u64, ceder: bool) {
        let en = ent(h);
        if let Some(nuevos) = en.pendientes.take() {
            // Cambiaron sus parámetros mientras corría: sale con su rezago y
            // vuelve a entrar con los nuevos.
            self.retirar_actual(h);
            ent(h).cargar(nuevos);
            ent(h).restante_rr = 0;
            self.encolar(h, ahora_tsc, false);
            return;
        }
        let banda = en.banda();
        match banda {
            Banda::TiempoReal => {
                let al_final = ceder || (en.efectivos.rotativo && en.agotada);
                if en.efectivos.rotativo && en.agotada {
                    en.restante_rr = en.efectivos.rebanada_ns;
                }
                en.donde = Donde::TiempoReal;
                self.rt.meter(h, !al_final);
                self.listos_rt += 1;
            }
            banda => {
                if ceder {
                    // Ceder corre el plazo una rebanada: los iguales pasan antes.
                    en.plazo = en.plazo.wrapping_add(prioridad::a_virtual(en.efectivos.rebanada_ns, en.inv));
                }
                en.donde = if banda == Banda::Inactiva { Donde::Inactiva } else { Donde::Justa };
                self.eevdf(banda).meter(h);
                self.listos_justos += 1;
            }
        }
        ent(h).sello_listo = 0;
        hilo(h).fijar_estado(hilo::estado::LISTO);
    }

    /// El hilo en curso se duerme. Si es justo y no es elegible, se queda en
    /// el árbol como diferido; si no, sale con su rezago.
    pub(super) fn dormir_actual(&mut self, h: Nodo) {
        if let Some(nuevos) = ent(h).pendientes.take() {
            // Parámetros nuevos: sale con su rezago y los carga para cuando
            // despierte.
            self.retirar_actual(h);
            ent(h).cargar(nuevos);
            return;
        }
        let banda = ent(h).banda();
        if banda != Banda::TiempoReal && !self.eevdf(banda).elegible(ent(h).v) {
            let en = ent(h);
            en.donde = if banda == Banda::Inactiva { Donde::Inactiva } else { Donde::Justa };
            en.diferido = true;
            self.eevdf(banda).meter(h);
            self.peso_ejecutable -= ent(h).peso_carga();
            return;
        }
        self.retirar_actual(h);
    }

    /// El hilo en curso sale de esta cola (muere o se va a otra CPU).
    pub(super) fn sacar_actual(&mut self, h: Nodo) {
        let pendientes = ent(h).pendientes.take();
        self.retirar_actual(h);
        if let Some(nuevos) = pendientes {
            ent(h).cargar(nuevos);
        }
    }

    /// Un hilo diferido despertó antes de salir: vuelve a ser ejecutable.
    pub(super) fn reactivar_diferido(&mut self, h: Nodo, ahora_tsc: u64) {
        let en = ent(h);
        assert!(en.diferido, "tareas: se reactivó un hilo que no estaba diferido");
        en.diferido = false;
        en.sello_listo = ahora_tsc;
        self.listos_justos += 1;
        self.peso_ejecutable += ent(h).peso_carga();
        hilo(h).fijar_estado(hilo::estado::LISTO);
    }

    /// Termina la salida de un diferido que la elección encontró elegible.
    fn completar_diferido(&mut self, h: Nodo) {
        let banda = ent(h).banda();
        let ev = self.eevdf(banda);
        ev.sacar(h);
        let (peso, v) = (ent(h).peso, ent(h).v);
        ev.restar(peso, v);
        ev.normalizar(None);
        let en = ent(h);
        en.vrezago = 0;
        en.diferido = false;
        en.donde = Donde::Fuera;
        hilo(h).en_cola.store(false, Ordering::Release);
    }

    /// Elige el próximo hilo y lo hace actual. El actual anterior ya fue
    /// devuelto, dormido o sacado.
    pub(super) fn elegir(&mut self) -> Nodo {
        let elegido = loop {
            let mejor_rt = self.rt.mejor();
            if !mejor_rt.is_null() && !self.tiempo_real_limitado() {
                break mejor_rt;
            }
            let mut encontrado = ptr::null();
            for banda in [Banda::Justa, Banda::Inactiva] {
                let ev = self.eevdf(banda);
                if ev.vacia() {
                    continue;
                }
                // SEGURIDAD: contrato del módulo.
                let n = unsafe { arbol::elegir(ev.raiz, |v| ev.elegible(v)) };
                if !n.is_null() {
                    encontrado = n;
                    break;
                }
            }
            if !encontrado.is_null() {
                if ent(encontrado).diferido {
                    self.completar_diferido(encontrado);
                    continue;
                }
                break encontrado;
            }
            if !mejor_rt.is_null() {
                break mejor_rt;
            }
            break ptr::null();
        };
        if elegido.is_null() {
            self.actual = self.inactivo;
            if !self.inactivo.is_null() {
                hilo(self.inactivo).en_cpu.store(true, Ordering::Release);
            }
            return self.inactivo;
        }
        self.tomar(elegido);
        elegido
    }

    /// Prioridad del actual, si es un hilo normal (no el inactivo).
    fn efectivos_actual(&self) -> Option<&Efectivos> {
        self.ocupada().then(|| &ent(self.actual).efectivos)
    }

    /// Indica si `h` (recién encolado aquí) debería correr ya en lugar del
    /// actual (preferencia al despertar).
    pub(super) fn debe_expropiar(&mut self, h: Nodo) -> bool {
        let Some(actual) = self.efectivos_actual().copied() else {
            return true;
        };
        let nuevo = ent(h).efectivos;
        let (pa, pn) = (actual.prioridad, nuevo.prioridad);
        if pn.banda != pa.banda {
            return pn.banda > pa.banda && !(pn.banda == Banda::TiempoReal && self.tiempo_real_limitado())
                || (pa.banda == Banda::TiempoReal && pn.banda == Banda::Justa && self.tiempo_real_limitado());
        }
        match pn.banda {
            Banda::TiempoReal => pn.nivel > pa.nivel,
            Banda::Justa => {
                if nuevo.lotes || ent(h).donde != Donde::Justa {
                    return false;
                }
                let (vn, plazo_n) = (ent(h).v, ent(h).plazo);
                let plazo_a = ent(self.actual).plazo;
                self.justa.elegible(vn) && antes(plazo_n, plazo_a)
            }
            Banda::Inactiva => false,
        }
    }

    /// Cuándo debe dispararse el temporizador de reparto para el actual, o
    /// `None` si nadie compite con él. `ahora` en ns del reloj monotónico.
    pub(super) fn limite_de_turno(&self, ahora: Instante) -> Option<Instante> {
        if !self.ocupada() {
            return None;
        }
        let en = ent(self.actual);
        let mut limite: Option<u64> = None;
        let mut proponer = |ns: u64| {
            limite = Some(limite.map_or(ns, |l| l.min(ns)));
        };
        match en.banda() {
            Banda::TiempoReal => {
                if en.efectivos.rotativo && self.rt.hay_en_nivel(en.efectivos.prioridad.nivel) {
                    proponer(en.restante_rr.max(1));
                }
                if let Some(restante) = self.tiempo_real_restante() {
                    proponer(restante.max(1));
                }
            }
            Banda::Justa | Banda::Inactiva => {
                if self.listos() > 0 {
                    let dv = en.plazo.wrapping_sub(en.v);
                    let dv = if (dv as i64) <= 0 { 0 } else { dv };
                    proponer(prioridad::a_real(dv, en.peso).max(prioridad::REBANADA_MINIMA_NS / 2));
                }
                if self.listos_rt > 0 {
                    // Tiempo real detenido por el límite: vuelve al empezar el
                    // periodo siguiente.
                    proponer(self.fin_periodo_tiempo_real().saturating_sub(self.ahora_ns).max(1));
                }
            }
        }
        if let Some(restante) = hilo(self.actual).proceso().grupo().cuota_restante(self.ahora_ns) {
            proponer(restante.max(1));
        }
        limite.map(|ns| ahora.saturating_add(i64::try_from(ns).unwrap_or(i64::MAX)))
    }

    /// Hilos encolados que se pueden mover a la CPU `destino`, para el robo
    /// y el equilibrio: no diferidos, sin CPU puesta, permitidos allí y fríos
    /// (no corrieron en los últimos `frio_tsc` ciclos). Devuelve el mejor
    /// candidato (el de menor prioridad entre los fríos, para no mover lo
    /// urgente lejos de su caché) o nulo.
    pub(super) fn candidato_migrable(&self, destino: usize, ahora_tsc: u64, frio_tsc: u64) -> Nodo {
        let apto = |h: Nodo| {
            let en = ent(h);
            !en.diferido
                && !hilo(h).en_cpu.load(Ordering::Acquire)
                && hilo(h).afinidad().contiene(destino)
                && ahora_tsc.wrapping_sub(en.ultimo_fin_tsc) >= frio_tsc
        };
        // Primero justos (recorrido en orden del árbol de la derecha: los de
        // mayor `v`, que menos derecho tienen a correr ya aquí).
        for ev in [&self.justa, &self.baja] {
            let mut pila: [Nodo; 64] = [ptr::null(); 64];
            let mut alto = 0usize;
            let mut n = ev.raiz;
            while !n.is_null() || alto > 0 {
                while !n.is_null() {
                    assert!(alto < pila.len(), "tareas: el árbol justo superó la altura máxima de un AVL");
                    pila[alto] = n;
                    alto += 1;
                    n = ent(n).der;
                }
                alto -= 1;
                let nodo = pila[alto];
                if apto(nodo) {
                    return nodo;
                }
                n = ent(nodo).izq;
            }
        }
        // Después tiempo real, desde el nivel más bajo.
        let mut mapa = self.rt.mapa;
        while mapa != 0 {
            let nivel = mapa.trailing_zeros() as usize;
            mapa &= mapa - 1;
            let mut n = self.rt.ultimo[nivel];
            while !n.is_null() {
                if apto(n) {
                    return n;
                }
                n = ent(n).rt_ant;
            }
        }
        ptr::null()
    }
}

/// Datos de la CPU que solo toca ella misma con interrupciones apagadas.
pub(super) struct Local {
    /// Hilo que cambió a este (para terminar el cambio).
    pub anterior: Nodo,
    /// Espacio cargado en CR3 (se sostiene mientras está cargado).
    pub espacio: Option<Arc<Espacio>>,
    pub espacio_huesped: bool,
    /// Espacio que se dejó de usar en el último cambio, para soltarlo con
    /// interrupciones habilitadas.
    pub soltar: Option<Arc<Espacio>>,
    /// FS y GS de usuario cargados en los MSR.
    pub fs: u64,
    pub gs: u64,
    /// Hilo cuyo estado vectorial está en los registros.
    pub vectorial_de: Nodo,
    /// Proceso (id) y generación del mapa de puertos cargado; 0 = cerrado.
    pub puertos_de: u64,
    pub puertos_generacion: u64,
    pub ssbd: bool,
    /// Registros de depuración de un hilo cargados en la CPU.
    pub depuracion_cargada: bool,
    /// Contabilidad rápida: modo actual y TSC de la última transición.
    pub modo: super::contabilidad::Modo,
    pub marca: u64,
}

/// Cola de una CPU con todo lo que el planificador guarda por CPU.
pub(super) struct ColaCpu {
    pub indice: usize,
    pub cola: Candado<Cola>,
    pub local: UnsafeCell<Local>,
    pub reparto: Temporizador,
    /// Núcleo físico (para los hermanos SMT).
    pub nucleo: AtomicU32,
    // Copias sin candado para el equilibrio y las mediciones.
    pub ejecutables: AtomicU32,
    pub carga: AtomicU64,
    pub utilizacion: AtomicU32,
    pub util_desde_ns: AtomicU64,
    pub util_ocupada: AtomicBool,
    pub latencias: Histograma,
    /// Hilos listos esperando CPU (sin el actual).
    pub listos: AtomicU32,
    /// Prioridad codificada del hilo en curso (0 si está inactiva).
    pub prioridad_actual: AtomicU64,
    /// Último despertar remoto que pidió armar el reparto (para no repetir IPI).
    pub ultimo_aviso_reparto: AtomicI64,
}

// SEGURIDAD: `cola` va con su candado; `local` solo lo toca su propia CPU con
// interrupciones apagadas (nunca dos referencias a la vez); el resto son
// atómicos o el temporizador, que es `Sync` por su cuenta.
unsafe impl Sync for ColaCpu {}
// SEGURIDAD: igual que arriba; la `ColaCpu` vive para siempre en su CPU.
unsafe impl Send for ColaCpu {}

impl ColaCpu {
    pub(super) fn nueva(indice: usize, nucleo: u32) -> ColaCpu {
        ColaCpu {
            indice,
            cola: Candado::new(Cola::nueva()),
            local: UnsafeCell::new(Local {
                anterior: ptr::null(),
                espacio: None,
                espacio_huesped: false,
                soltar: None,
                fs: 0,
                gs: 0,
                vectorial_de: ptr::null(),
                puertos_de: 0,
                puertos_generacion: 0,
                ssbd: false,
                depuracion_cargada: false,
                modo: super::contabilidad::Modo::Nucleo,
                marca: 0,
            }),
            reparto: Temporizador::new(),
            nucleo: AtomicU32::new(nucleo),
            ejecutables: AtomicU32::new(0),
            carga: AtomicU64::new(0),
            utilizacion: AtomicU32::new(0),
            util_desde_ns: AtomicU64::new(0),
            util_ocupada: AtomicBool::new(false),
            latencias: Histograma::nuevo(),
            listos: AtomicU32::new(0),
            prioridad_actual: AtomicU64::new(0),
            ultimo_aviso_reparto: AtomicI64::new(0),
        }
    }

    /// Datos locales de la CPU.
    ///
    /// # Seguridad
    /// Solo desde esta misma CPU, con interrupciones apagadas, y sin otra
    /// referencia a `Local` viva.
    #[allow(clippy::mut_from_ref)]
    pub(super) unsafe fn local(&self) -> &mut Local {
        // SEGURIDAD: lo exige la función.
        unsafe { &mut *self.local.get() }
    }

    /// Publica la cantidad de ejecutables (listos más el actual ocupado).
    pub(super) fn publicar(&self, cola: &Cola) {
        let ejecutables = cola.listos() + u32::from(cola.ocupada());
        self.ejecutables.store(ejecutables, Ordering::Relaxed);
        self.listos.store(cola.listos(), Ordering::Relaxed);
    }
}
