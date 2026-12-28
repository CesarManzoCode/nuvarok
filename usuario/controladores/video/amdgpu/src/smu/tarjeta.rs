//! Las tarjetas desde Vega 10: sensor y ventilador por el bloque térmico (THM)
//! y, si el procesador de energía contesta, medidas, perfiles, topes, apagado
//! del motor gráfico y BACO por su buzón. Los datos de cada generación están en
//! `familias`. Fuentes en `docs/investigacion/externa/I-124.md`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::video::{Medidas, Perfil, Reloj, Ventilacion};

use super::energia::{Buzon, TABLA_MEDIDAS_LARGO, VERSION, buzon_de};
use super::familias::{Campo, Familia, Frecuencias, Funciones, Termico, familia};
use super::v12::hablar;
use super::guardia::Devolucion;
use super::video::CorrienteVideo;
use crate::base::chips::Version;
use crate::base::memoria::{BuferVideo, Memorias};
use crate::base::registros::Mmio;
use crate::gpu::registros::sacar32;
use crate::interfaz::{Bloque, Bufer, Falla, MemoriaVideo, R, Registros};

/// El reloj con que se cuentan las vueltas es de 25 MHz.
const VUELTAS: u64 = 2_500 * 60 * 10_000;
/// Desde aquí el ventilador vuelve al automático, pida lo que pida el usuario.
const CRITICA: i32 = 95_000;
/// `CG_FDO_CTRL2`: modo del PWM en los bits 13:11; 1 es fijo.
const MODO_PWM: u32 = 0x3800;
const MODO_FIJO: u32 = 1 << 11;

/// Enciende o apaga funciones sueltas del procesador de energía.
pub(super) fn conmutar_funciones(
    regs: &dyn Registros,
    buzon: Buzon,
    funciones: Funciones,
    que: &str,
    mascara: u64,
    encender: bool,
) -> R<()> {
    match funciones {
        Funciones::Entera { encender: subir, apagar } => {
            hablar(regs, buzon, que, if encender { subir } else { apagar }, mascara as u32).map(drop)
        }
        Funciones::Mitades { encender: subir, apagar } => {
            let [baja, alta] = if encender { subir } else { apagar };
            hablar(regs, buzon, que, baja, mascara as u32)?;
            hablar(regs, buzon, que, alta, (mascara >> 32) as u32).map(drop)
        }
    }
}

/// Quién lleva el ventilador donde hay esa función: el procesador de energía
/// (automático) o los registros del bloque térmico.
pub(super) fn gobierno_del_ventilador(
    regs: &dyn Registros,
    buzon: Buzon,
    funciones: Funciones,
    funcion: u8,
    procesador: bool,
) -> R<()> {
    conmutar_funciones(regs, buzon, funciones, "ventilador del procesador de energía", 1u64 << funcion, procesador)
}

struct Smu {
    buzon: Buzon,
    bufer: BuferVideo,
    /// El límite de consumo con que arrancó, en W.
    potencia_fabrica: Option<u32>,
}

pub struct Tarjeta {
    mp1: Version,
    gc: Version,
    familia: Familia,
    smu: Option<Smu>,
    /// `CG_FDO_CTRL0` y `CTRL2` antes de tomar el ventilador.
    antes: Option<(u32, u32)>,
    curva: Vec<(i32, u8)>,
}

fn desconocida(mp1: Version, gc: Version) -> Falla {
    Falla::nueva(format!("no soportado: el procesador de energía {:?} con gráficos {:?}", mp1, gc))
}

impl Tarjeta {
    pub fn nueva(regs: &dyn Registros, memorias: &Memorias, mp1: Version, gc: Version) -> R<(Tarjeta, String)> {
        let familia = familia(mp1, gc, 0).ok_or_else(|| desconocida(mp1, gc))?;
        let mut t = Tarjeta { mp1, gc, familia, smu: None, antes: None, curva: Vec::new() };
        let detalle = match t.conectar(regs, memorias) {
            Some(Ok(d)) => d,
            Some(Err(f)) => format!(
                "{}: sensor de temperatura y ventilador; el procesador de energía no contesta ({}), hace falta que el PSP cargue su microcódigo",
                t.familia.nombre, f
            ),
            None => String::from(t.familia.nombre),
        };
        Ok((t, detalle))
    }

    /// Busca al procesador de energía si todavía no contestó. `None`: ya está.
    pub(super) fn conectar(&mut self, regs: &dyn Registros, memorias: &Memorias) -> Option<R<String>> {
        if self.smu.is_some() {
            return None;
        }
        Some(self.buscar(regs, memorias))
    }

    fn buscar(&mut self, regs: &dyn Registros, memorias: &Memorias) -> R<String> {
        let buzon = buzon_de(self.mp1);
        let programa = hablar(regs, buzon, "versión", VERSION, 0)?;
        // La disposición de sus medidas puede depender de la versión.
        self.familia = familia(self.mp1, self.gc, programa).ok_or_else(|| desconocida(self.mp1, self.gc))?;
        let interfaz = hablar(regs, buzon, "versión de la interfaz", 0x03, 0)?;
        let bufer = memorias.reservar_video(TABLA_MEDIDAS_LARGO, 4096)?;
        let potencia_fabrica = self
            .familia
            .mensajes
            .leer_potencia
            .and_then(|m| hablar(regs, buzon, "límite de consumo", m, 0).ok())
            .filter(|w| *w != 0);
        self.smu = Some(Smu { buzon, bufer, potencia_fabrica });
        // Otro pudo dejar el ventilador fijo antes de este arranque.
        let ventilador = match self.del_procesador(regs, true) {
            Ok(()) => String::new(),
            Err(f) => format!("; ventilador sin pasar a automático: {f}"),
        };
        Ok(format!(
            "{}: procesador de energía con programa {:#x}, interfaz {}, límite {} W{ventilador}",
            self.familia.nombre,
            programa,
            interfaz,
            potencia_fabrica.map_or_else(|| String::from("sin leer"), |w| format!("{}", w))
        ))
    }

    /// Pasa el ventilador al procesador de energía, o se lo quita. Sin él o sin
    /// esa función no hay nada que pasar.
    fn del_procesador(&self, regs: &dyn Registros, si: bool) -> R<()> {
        match (&self.smu, self.familia.mensajes.ventilador) {
            (Some(s), Some(funcion)) => {
                gobierno_del_ventilador(regs, s.buzon, self.familia.mensajes.funciones, funcion, si)
            }
            _ => Ok(()),
        }
    }

    fn termico(&self) -> Termico {
        self.familia.termico
    }

    /// Milésimas de grado, o `None` si el sensor no contesta.
    fn temperatura(&self, regs: &dyn Registros) -> Option<i32> {
        let v = regs.leer(Bloque::Thm, 0, self.termico().temperatura);
        (v != u32::MAX).then(|| (v >> 9 & 0x1ff) as i32 * 1_000)
    }

    pub fn medir(&self, regs: &dyn Registros, memorias: &Memorias) -> R<Medidas> {
        let nombre = String::from;
        let mut m = Medidas::default();
        let borde = self.temperatura(regs).ok_or_else(|| Falla::nueva("el sensor de temperatura no contesta"))?;
        // Con 0 no hay lectura del ventilador: no se inventa una.
        let periodo = regs.leer(Bloque::Thm, 0, self.termico().vueltas);
        if periodo != 0 && periodo != u32::MAX {
            m.ventiladores.push((nombre("gráfica"), (VUELTAS / u64::from(periodo)) as u32));
        }
        if let (Some(smu), Some(f)) = (&self.smu, &self.familia.formato) {
            let (s, mensajes) = (smu, self.familia.mensajes);
            let d = s.bufer.direccion();
            hablar(regs, s.buzon, "lugar de la tabla, parte alta", mensajes.alta, (d >> 32) as u32)?;
            hablar(regs, s.buzon, "lugar de la tabla, parte baja", mensajes.baja, d as u32)?;
            memorias.vaciar_hdp();
            hablar(regs, s.buzon, "traer las medidas", mensajes.traer, f.tabla)?;
            memorias.vaciar_hdp();
            let campo = |Campo(en, bytes): Campo| {
                let v = sacar32(&s.bufer, en & !3) >> (8 * (en & 3));
                if bytes == 2 { v & 0xffff } else { v }
            };
            // Sin las funciones encendidas la tabla llega en cero: queda el sensor.
            let graficos = campo(f.reloj_graficos);
            if graficos != 0 || campo(f.borde) != 0 {
                let grados = |c: Campo| (campo(c) as i32).saturating_mul(1_000);
                m.temperaturas.push((nombre("gráfica"), grados(f.borde)));
                m.temperaturas.push((nombre("punto más caliente"), grados(f.punto)));
                m.temperaturas.push((nombre("memoria de video"), grados(f.memoria)));
                m.relojes.push((nombre("gráficos"), graficos.saturating_mul(1_000)));
                m.relojes.push((nombre("memoria"), campo(f.reloj_memoria).saturating_mul(1_000)));
                m.potencia_mw = Some(campo(f.consumo).saturating_mul(1_000));
                m.uso.push((nombre("gráficos"), campo(f.actividad).saturating_mul(10).min(1000)));
                if let (true, Some(v)) = (m.ventiladores.is_empty(), f.ventilador) {
                    m.ventiladores.push((nombre("gráfica"), campo(v)));
                }
            }
        }
        if m.temperaturas.is_empty() {
            m.temperaturas.push((nombre("gráfica"), borde));
        }
        Ok(m)
    }

    pub(super) fn jpeg(&self) -> CorrienteVideo {
        match (&self.smu, self.familia.mensajes.jpeg) {
            (Some(s), Some((encender, apagar))) => CorrienteVideo::Buzon { buzon: s.buzon, encender, apagar, argumento: 0 },
            _ => CorrienteVideo::Ninguna,
        }
    }

    pub(super) fn video(&self) -> CorrienteVideo {
        let m = self.familia.mensajes;
        match (&self.smu, m.video) {
            (Some(s), Some((encender, apagar, argumento))) => {
                CorrienteVideo::Buzon { buzon: s.buzon, encender, apagar, argumento }
            }
            (Some(s), None) if m.video_funciones != 0 => {
                CorrienteVideo::Funciones { buzon: s.buzon, funciones: m.funciones, mascara: m.video_funciones }
            }
            _ => CorrienteVideo::Ninguna,
        }
    }

    fn smu(&self) -> R<&Smu> {
        self.smu.as_ref().ok_or_else(|| Falla::nueva("el procesador de energía no contesta: falta su microcódigo"))
    }

    fn mandar(&self, regs: &dyn Registros, que: &str, mensaje: u32, argumento: u32) -> R<u32> {
        hablar(regs, self.smu()?.buzon, que, mensaje, argumento)
    }

    fn falta(&self, que: &str) -> Falla {
        Falla::nueva(format!("no soportado en {}: {}", self.familia.nombre, que))
    }

    pub fn fijar_perfil(&self, regs: &dyn Registros, perfil: Perfil) -> R<()> {
        let m = self.familia.mensajes;
        self.mandar(regs, "perfil de carga", m.carga, m.carga_de(perfil)).map(drop)
    }

    /// Límite de consumo vigente y el de arranque, en W.
    pub fn limite_potencia(&self, regs: &dyn Registros) -> R<(u32, Option<u32>)> {
        let m = self.familia.mensajes.leer_potencia.ok_or_else(|| self.falta("leer el límite de consumo"))?;
        let ahora = self.mandar(regs, "límite de consumo", m, 0)?;
        Ok((ahora, self.smu()?.potencia_fabrica))
    }

    /// El procesador de energía rechaza lo que pase de lo que admite la tarjeta.
    pub fn fijar_limite_potencia(&self, regs: &dyn Registros, vatios: u32) -> R<()> {
        if vatios == 0 || vatios > 0xffff {
            return Err(Falla::nueva(format!("límite de consumo fuera de rango: {} W", vatios)));
        }
        self.mandar(regs, "fijar el límite de consumo", self.familia.mensajes.fijar_potencia, vatios).map(drop)
    }

    /// El número de un reloj para los mensajes: su lugar en `CurrClock`.
    fn numero(&self, reloj: Reloj) -> R<u32> {
        Ok(match reloj {
            Reloj::Graficos => 0,
            Reloj::Memoria => {
                let Campo(en, bytes) = self.familia.formato.as_ref().ok_or_else(|| self.falta("el reloj de memoria"))?.reloj_memoria;
                (en / usize::from(bytes)) as u32
            }
        })
    }

    fn frecuencias(&self) -> R<&'static Frecuencias> {
        let m = self.familia.mensajes;
        m.frecuencias.as_ref().ok_or_else(|| self.falta("poner topes a los relojes"))
    }

    /// Mínimo y máximo de un reloj, en MHz.
    pub fn rango_reloj(&self, regs: &dyn Registros, reloj: Reloj) -> R<(u32, u32)> {
        let (f, n) = (self.frecuencias()?, self.numero(reloj)? << 16);
        Ok((self.mandar(regs, "reloj mínimo", f.minimo, n)?, self.mandar(regs, "reloj máximo", f.maximo, n)?))
    }

    /// Topes de un reloj, en MHz.
    pub fn fijar_reloj(&self, regs: &dyn Registros, reloj: Reloj, minimo: u32, maximo: u32) -> R<()> {
        if minimo > maximo || maximo > 0xffff {
            return Err(Falla::nueva(format!("topes de reloj imposibles: {} a {} MHz", minimo, maximo)));
        }
        let (f, n) = (self.frecuencias()?, self.numero(reloj)? << 16);
        self.mandar(regs, "tope de arriba del reloj", f.suave_max, n | maximo)?;
        self.mandar(regs, "tope de abajo del reloj", f.suave_min, n | minimo).map(drop)
    }

    /// Que el motor gráfico se pueda apagar solo cuando no trabaja.
    pub fn permitir_gfxoff(&self, regs: &dyn Registros, permitir: bool) -> R<()> {
        let (si, no) = self.familia.mensajes.gfxoff.ok_or_else(|| self.falta("GFXOFF"))?;
        self.mandar(regs, "GFXOFF", if permitir { si } else { no }, 0).map(drop)
    }

    /// Apaga la tarjeta dejando vivo el bus. Todo lo que tenía se pierde.
    pub fn entrar_baco(&mut self, regs: &dyn Registros) -> R<()> {
        self.restaurar(regs)?;
        self.mandar(regs, "entrar en BACO", self.familia.mensajes.entrar_baco, 0).map(drop)
    }

    pub fn salir_baco(&self, regs: &dyn Registros) -> R<()> {
        let m = self.familia.mensajes.salir_baco.ok_or_else(|| self.falta("salir de BACO por mensaje"))?;
        self.mandar(regs, "salir de BACO", m, 0).map(drop)
    }

    /// Antes de que la plataforma le corte la corriente (BOCO).
    pub fn preparar_descarga(&mut self, regs: &dyn Registros) -> R<()> {
        self.restaurar(regs)?;
        self.mandar(regs, "preparar la descarga", self.familia.mensajes.descargar, 0).map(drop)
    }

    fn poner_ventilador(&mut self, regs: &dyn Registros, porciento: u8) -> R<()> {
        let base = self.termico().ventilador;
        let (ctrl0, ctrl1, ctrl2) = (base, base + 1, base + 2);
        let tope = regs.leer(Bloque::Thm, 0, ctrl1) & 0xff;
        if tope == 0 {
            return Err(self.falta("gobernar el ventilador: el bloque térmico no dice su tope de PWM"));
        }
        if self.antes.is_none() {
            // Primero se le quita al procesador, o seguiría escribiendo encima.
            self.del_procesador(regs, false)?;
            self.antes = Some((regs.leer(Bloque::Thm, 0, ctrl0), regs.leer(Bloque::Thm, 0, ctrl2)));
        }
        let ciclo = u32::from(porciento.min(100)) * tope / 100;
        regs.cambiar(Bloque::Thm, 0, ctrl0, 0xff, ciclo);
        regs.cambiar(Bloque::Thm, 0, ctrl2, 0xff, 0);
        regs.cambiar(Bloque::Thm, 0, ctrl2, MODO_PWM, MODO_FIJO);
        if regs.leer(Bloque::Thm, 0, ctrl2) & MODO_PWM != MODO_FIJO {
            return Err(self.falta("gobernar el ventilador: el bloque térmico no tomó el modo"));
        }
        Ok(())
    }

    /// Como `poner_ventilador`; si falla a medias, vuelve al automático.
    fn poner_o_soltar(&mut self, regs: &dyn Registros, porciento: u8) -> R<()> {
        self.poner_ventilador(regs, porciento).map_err(|f| match self.soltar(regs) {
            Ok(()) => f,
            Err(g) => Falla::nueva(format!("{f}; y al volver al automático: {g}")),
        })
    }

    /// Si el ventilador está tomado (fijo o con curva).
    pub fn tomado(&self) -> bool {
        self.antes.is_some()
    }

    /// Lo que la guardia escribiría para devolver el ventilador. Se pide antes
    /// de tomarlo.
    pub fn devolucion(&self, regs: &Mmio) -> R<Devolucion> {
        let base = self.termico().ventilador;
        let en = |bloque, segmento, registro| {
            regs.en_bar(bloque, segmento, registro).ok_or_else(|| self.falta("vigilar el ventilador: un registro no se alcanza"))
        };
        let (v0, v2) = self.antes.unwrap_or_else(|| (regs.leer(Bloque::Thm, 0, base), regs.leer(Bloque::Thm, 0, base + 2)));
        let registros = [(en(Bloque::Thm, 0, base)?, v0), (en(Bloque::Thm, 0, base + 2)?, v2)];
        let mensajes = match (&self.smu, self.familia.mensajes.ventilador) {
            (Some(s), Some(funcion)) => {
                let (orden, dato, respuesta) = s.buzon;
                let buzon = [en(orden.0, orden.1, orden.2)?, en(dato.0, dato.1, dato.2)?, en(respuesta.0, respuesta.1, respuesta.2)?];
                let mascara = 1u64 << funcion;
                let lista = match self.familia.mensajes.funciones {
                    Funciones::Entera { encender, .. } => [Some((encender, mascara as u32)), None],
                    Funciones::Mitades { encender: [baja, alta], .. } => {
                        [Some((baja, mascara as u32)), Some((alta, (mascara >> 32) as u32))]
                    }
                };
                Some((buzon, lista))
            }
            _ => None,
        };
        Ok(Devolucion { registros, mensajes })
    }

    /// Los registros como estaban y el ventilador otra vez automático, aunque no
    /// se hubiera llegado a tomarlo entero.
    fn soltar(&mut self, regs: &dyn Registros) -> R<()> {
        self.curva.clear();
        if let Some((v0, v2)) = self.antes.take() {
            let base = self.termico().ventilador;
            regs.escribir(Bloque::Thm, 0, base, v0);
            regs.escribir(Bloque::Thm, 0, base + 2, v2);
        }
        self.del_procesador(regs, true)
    }

    /// Devuelve el ventilador a automático, si se había tomado.
    pub fn restaurar(&mut self, regs: &dyn Registros) -> R<()> {
        if self.antes.is_none() {
            self.curva.clear();
            return Ok(());
        }
        self.soltar(regs)
    }

    pub fn fijar_ventilador(&mut self, regs: &dyn Registros, como: Ventilacion) -> R<()> {
        // Si ya estaba tomado, el procesador pudo haberlo recuperado al volver
        // a ponerse en marcha: se le quita otra vez.
        if self.antes.is_some() && como != Ventilacion::Automatica {
            self.del_procesador(regs, false)?;
        }
        match como {
            Ventilacion::Automatica => self.restaurar(regs),
            Ventilacion::Fija { porciento } => {
                self.curva.clear();
                self.poner_o_soltar(regs, porciento)
            }
            Ventilacion::Curva(puntos) => {
                if puntos.is_empty() || puntos.windows(2).any(|p| p[0].0 >= p[1].0) {
                    return Err(Falla::nueva("la curva del ventilador pide puntos de temperatura en orden creciente"));
                }
                self.curva = puntos;
                self.atender(regs)
            }
        }
    }

    /// Sigue la curva y devuelve el automático si la tarjeta se calienta de más.
    pub fn atender(&mut self, regs: &dyn Registros) -> R<()> {
        if self.antes.is_none() && self.curva.is_empty() {
            return Ok(());
        }
        let t = self.temperatura(regs);
        let Some(t) = t.filter(|t| *t < CRITICA) else {
            self.soltar(regs)?;
            return Err(Falla::nueva(format!("el ventilador vuelve al automático: temperatura {:?} milésimas", t)));
        };
        if self.curva.is_empty() {
            return Ok(());
        }
        let porciento = segun_curva(&self.curva, t);
        self.poner_o_soltar(regs, porciento)
    }
}

fn segun_curva(curva: &[(i32, u8)], t: i32) -> u8 {
    let mut antes: Option<(i32, u8)> = None;
    for &(temperatura, porciento) in curva {
        if t <= temperatura {
            let Some((t0, p0)) = antes else { return porciento };
            let tramo = i64::from(temperatura.saturating_sub(t0)).max(1);
            let dentro = i64::from(t.saturating_sub(t0));
            let p = i64::from(p0) + (i64::from(porciento) - i64::from(p0)) * dentro / tramo;
            return p.clamp(0, 100) as u8;
        }
        antes = Some((temperatura, porciento));
    }
    100
}
