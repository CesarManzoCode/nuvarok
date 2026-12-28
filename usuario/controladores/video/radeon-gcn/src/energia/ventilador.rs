//! El ventilador de una tarjeta. De fábrica lo lleva el chip como lo dejó el
//! BIOS. Se toma solo si se pide: lo que fija quien usa la máquina (un ciclo o
//! una curva suya) o la curva de la placa (perfil de rendimiento), con su
//! histéresis; siempre con la guardia (`guardia`) vigilando que se lo siga
//! atendiendo. Lo del usuario manda sobre la curva de la placa, y la
//! temperatura crítica sobre lo del usuario.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;

use controlador::familias::video::Ventilacion;
use controlador::{Causa, Fallo};

use super::guardia::{Compartido, Guardia, MODO, TEMPERATURA_MINIMA};
use super::powerplay::Curva;
use crate::chip::{Chip, Familia};
use crate::mmio::Mmio;

const CICLO_FIJO: u32 = 0xff;
const MODO_FIJO: u32 = 1 << 11;
const CTRL2_SI: u32 = 0x1d7;
const CTRL2_SMC: u32 = 0xc030_006c;
const TODO: u32 = 10_000;

pub struct Ventilador {
    smc: bool,
    /// La curva de la placa, si PowerPlay la trae.
    curva: Option<Curva>,
    /// El ventilador lo mueve el propio chip y no un controlador aparte.
    propio: bool,
    /// Ya estaba en ciclo fijo al abrir: no se sabe cuál es su automático.
    ya_fijo: bool,
    pedida: bool,
    /// Lo que fijó quien usa la máquina; nunca `Automatica`.
    fijado: Option<Ventilacion>,
    /// Si lo fijado llegó a ponerse, para avisar cuando hay que ponerlo otra vez.
    puesto_lo_fijado: bool,
    /// Se crea la primera vez que hace falta.
    guardia: Option<Guardia>,
    /// Ciclo puesto, en centésimas de por ciento, y a qué temperatura.
    ciclo: u32,
    a: u32,
}

/// El por ciento que pide la curva del usuario a `t` milésimas: entre dos puntos
/// se interpola, bajo el primero vale el primero y sobre el último va al 100.
fn segun_puntos(puntos: &[(i32, u8)], t: i32) -> u8 {
    let mut antes: Option<(i32, u8)> = None;
    for &(temperatura, porciento) in puntos {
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

fn comprobar(como: &Ventilacion) -> Result<(), Fallo> {
    let mal = |texto: String| Err(Fallo::nuevo(Causa::Argumento, texto));
    match como {
        Ventilacion::Automatica => Ok(()),
        Ventilacion::Fija { porciento } if *porciento > 100 => mal(format!("el ventilador al {porciento} %: el máximo es 100")),
        Ventilacion::Fija { .. } => Ok(()),
        Ventilacion::Curva(puntos) => {
            if puntos.is_empty() || puntos.windows(2).any(|p| p[0].0 >= p[1].0) {
                return mal(String::from("la curva del ventilador pide puntos de temperatura en orden creciente"));
            }
            match puntos.iter().find(|p| p.1 > 100) {
                Some(p) => mal(format!("la curva del ventilador pide {} %: el máximo es 100", p.1)),
                None => Ok(()),
            }
        }
    }
}

/// Escribe un ciclo, en centésimas, y pasa a ciclo fijo.
fn escribir_ciclo(registros: &Compartido, ciclo: u32) -> Result<(), Fallo> {
    let maximo = registros.leer(1) & CICLO_FIJO;
    if maximo == 0 {
        registros.devolver();
        return Err(Fallo::protocolo("el control del ventilador no declara su ciclo máximo"));
    }
    let duro = (u64::from(ciclo.min(TODO)) * u64::from(maximo) / u64::from(TODO)) as u32;
    registros.escribir(0, registros.leer(0) & !CICLO_FIJO | duro);
    let ctrl2 = registros.leer(2);
    registros.tomar(ctrl2);
    registros.escribir(2, ctrl2 & !(MODO | TEMPERATURA_MINIMA) | MODO_FIJO);
    let quedo = registros.leer(2);
    if quedo & MODO != MODO_FIJO {
        registros.devolver();
        return Err(Fallo::protocolo(format!("el ventilador no tomó el ciclo fijo: CG_FDO_CTRL2 quedó en {quedo:#x}")));
    }
    Ok(())
}

impl Ventilador {
    /// `propio`: PowerPlay declara que lo mueve el sensor del chip.
    pub fn nuevo(chip: Chip, curva: Option<Curva>, propio: bool) -> Option<Ventilador> {
        (!chip.integrada()).then_some(Ventilador {
            smc: chip.familia() != Familia::Si,
            curva,
            propio,
            ya_fijo: false,
            pedida: false,
            fijado: None,
            puesto_lo_fijado: false,
            guardia: None,
            ciclo: 0,
            a: 0,
        })
    }

    /// Mira al abrir si el chip ya lo tiene en ciclo fijo sin que se lo haya
    /// tomado.
    pub fn en_ciclo_fijo(&mut self, mmio: &Mmio) -> bool {
        let ctrl2 = if self.smc { mmio.leer_smc(CTRL2_SMC) } else { mmio.leer(CTRL2_SI) };
        self.ya_fijo = ctrl2 & MODO == MODO_FIJO;
        self.ya_fijo
    }

    /// Sin guardia que vigile no se toma.
    fn guardar(&mut self, mmio: &Rc<Mmio>) -> Result<(), Fallo> {
        if self.guardia.is_none() {
            self.guardia = Some(Guardia::nueva(mmio, self.smc)?);
        }
        Ok(())
    }

    /// Pide la curva de la placa, si la hay.
    pub fn pedir(&mut self, mmio: &Rc<Mmio>) -> Result<(), Fallo> {
        if self.curva.is_some() {
            self.guardar(mmio)?;
            self.pedida = true;
        }
        Ok(())
    }

    /// Deja de pedirla: sin nada del usuario, el ventilador vuelve al chip.
    pub fn dejar(&mut self) {
        self.pedida = false;
        if self.fijado.is_none() {
            self.soltar();
        }
    }

    /// Lo que fija quien usa la máquina. `temperatura` en milésimas; `caliente`
    /// es que pasó el límite de la placa.
    pub fn fijar(
        &mut self,
        como: &Ventilacion,
        mmio: &Rc<Mmio>,
        temperatura: Option<i32>,
        caliente: bool,
    ) -> Result<(), Fallo> {
        if *como == Ventilacion::Automatica {
            self.olvidar_lo_fijado();
            self.soltar();
            return Ok(());
        }
        if !self.propio {
            return Err(Fallo::no_soportado(
                "gobernar el ventilador: PowerPlay no declara que lo mueva el chip",
            ));
        }
        if self.ya_fijo {
            return Err(Fallo::no_soportado(
                "gobernar el ventilador: ya estaba en ciclo fijo al abrir y no se sabe cómo devolverlo",
            ));
        }
        comprobar(como)?;
        let t = temperatura
            .ok_or_else(|| Fallo::protocolo("sin una temperatura creíble no se toma el ventilador"))?;
        if caliente {
            let texto = format!("la gráfica está a {} °C, en su límite: el ventilador no se toma", t / 1000);
            return Err(Fallo::nuevo(Causa::Rechazado, texto));
        }
        self.guardar(mmio)?;
        let antes = self.fijado.replace(como.clone());
        let puesto = self.ajustar(t, false).map(drop);
        if puesto.is_err() {
            self.fijado = antes;
            self.soltar();
        }
        puesto
    }

    /// Según la temperatura, en milésimas de grado; sin nada pedido no toca
    /// nada. `forzar` es la temperatura crítica: lo fijado se suelta y la curva
    /// de la placa va al máximo. Da lo que haya que avisar.
    pub fn ajustar(&mut self, temperatura_mc: i32, forzar: bool) -> Result<Option<String>, Fallo> {
        let mut aviso = None;
        if let Some(como) = self.fijado.clone() {
            if forzar {
                self.olvidar_lo_fijado();
                self.soltar();
                aviso = Some(format!(
                    "la gráfica llegó a {} °C: el ventilador deja lo que se fijó y vuelve al automático",
                    temperatura_mc / 1000
                ));
            } else {
                let porciento = match &como {
                    Ventilacion::Fija { porciento } => *porciento,
                    Ventilacion::Curva(puntos) => segun_puntos(puntos, temperatura_mc),
                    Ventilacion::Automatica => return Ok(None),
                };
                let Some(guardia) = &self.guardia else { return Ok(None) };
                let ciclo = u32::from(porciento.min(100)) * 100;
                let (_turno, registros) = guardia.atender();
                let tomado = registros.tomado();
                if !tomado || ciclo != self.ciclo {
                    escribir_ciclo(registros, ciclo)?;
                }
                if !tomado && self.puesto_lo_fijado {
                    aviso = Some(String::from("el ventilador había vuelto al automático; ya está otra vez como se fijó"));
                }
                self.ciclo = ciclo;
                self.puesto_lo_fijado = true;
                return Ok(aviso);
            }
        }
        let (true, Some(c)) = (self.pedida, self.curva) else { return Ok(aviso) };
        let t = (temperatura_mc.max(0) / 10) as u32;
        let ciclo_pedido = if forzar { TODO } else { pedido(&c, t) };
        let (puesto, a) = (self.ciclo, self.a);
        let Some(guardia) = &self.guardia else { return Ok(aviso) };
        let (_turno, registros) = guardia.atender();
        let tomado = registros.tomado();
        if !forzar && t < c.t_min {
            registros.devolver();
            return Ok(aviso);
        }
        if !forzar && !tomado && t < c.t_med {
            return Ok(aviso);
        }
        let mut ciclo = ciclo_pedido;
        // Para bajar, la temperatura tiene que haber caído la histéresis.
        if tomado && !forzar && ciclo < puesto && t.saturating_add(c.histeresis) > a {
            ciclo = puesto;
        }
        if tomado && ciclo == puesto {
            return Ok(aviso);
        }
        escribir_ciclo(registros, ciclo)?;
        self.ciclo = ciclo;
        self.a = t;
        Ok(aviso)
    }

    /// Lo del usuario deja de valer; el servicio lo vuelve a poner si quiere.
    pub fn olvidar_lo_fijado(&mut self) {
        self.fijado = None;
        self.puesto_lo_fijado = false;
    }

    /// Devuelve el ventilador al chip; lo pedido sigue pedido.
    pub fn soltar(&mut self) {
        if let Some(g) = &self.guardia {
            g.soltar();
        }
    }

    /// Tras perder la energía ya no hay nada que devolver.
    pub fn olvidar(&mut self) {
        self.ya_fijo = false;
        if let Some(g) = &self.guardia {
            g.olvidar();
        }
    }

    /// El ciclo que se está poniendo, en por ciento, si está tomado.
    pub fn puesto(&self) -> Option<u32> {
        self.guardia.as_ref().is_some_and(Guardia::tomado).then_some(self.ciclo / 100)
    }
}

/// El ciclo que la curva de la placa pide a `t` centésimas de grado.
fn pedido(c: &Curva, t: u32) -> u32 {
    let entre = |t0: u32, t1: u32, d0: u32, d1: u32| {
        let parte = u64::from(t.saturating_sub(t0)) * u64::from(d1.saturating_sub(d0))
            / u64::from(t1.saturating_sub(t0).max(1));
        d0 + parte.min(u64::from(d1.saturating_sub(d0))) as u32
    };
    if t <= c.t_min {
        c.ciclo_min
    } else if t <= c.t_med {
        entre(c.t_min, c.t_med, c.ciclo_min, c.ciclo_med)
    } else if t <= c.t_alta {
        entre(c.t_med, c.t_alta, c.ciclo_med, c.ciclo_alto)
    } else if t < c.t_max {
        entre(c.t_alta, c.t_max, c.ciclo_alto, TODO)
    } else {
        TODO
    }
}
