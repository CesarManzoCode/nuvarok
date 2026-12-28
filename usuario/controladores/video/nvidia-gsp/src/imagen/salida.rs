//! Las salidas de la gráfica: qué monitor hay, su EDID, el codificador que se
//! le da, el entrenamiento de DisplayPort y las órdenes de HDMI. Todo lo hace
//! el RM; aquí se decide qué pedirle.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::video::{Modo, TipoConector};
use controlador::{Causa, Fallo, espera};
use pantalla::canal_aux::{self, Aux, Contestacion, DdcPorAux};
use pantalla::edid::Edid;
use pantalla::enlace::{self, Capacidades, Enlace, Limites};
use pantalla::{ddc, panel};

use crate::chip::Generacion;
use crate::datos::Datos;
use crate::imagen::compresion::{self, Compresion};
use crate::imagen::nucleo::Tiempos;
use crate::imagen::ventana::Escala;
use crate::rm::{Cliente, rechazo};

/// El objeto de las órdenes comunes de pantalla.
pub const COMUN: u32 = 0x0073_0000;

/// Con más reloj TMDS hace falta la señal de HDMI 2.1.
const TMDS_MAXIMO_KHZ: u32 = 600_000;
/// Donde se le anuncia al monitor la corrección de errores (DPCD).
const FEC_LISTO: u32 = 0x120;
/// Desde aquí una DVI necesita los dos enlaces.
const TMDS_SENCILLO_KHZ: u32 = 165_000;

/// Las órdenes a la pantalla.
pub struct Ordenes(pub Rc<Cliente>);

impl Ordenes {
    pub fn dar(&self, orden: u32, p: &Datos) -> Result<Datos, Fallo> {
        self.0.control(COMUN, orden, p)
    }

    /// Repite mientras el RM pida esperar (un panel que se está encendiendo);
    /// `espera_en` es dónde dice cuántos milisegundos.
    fn insistir(&self, orden: u32, p: &Datos, espera_en: usize) -> Result<Datos, Fallo> {
        let mut intentos = 0;
        loop {
            let (e, r) = self.0.rm.control_bruto(self.0.h, COMUN, orden, p)?;
            if e == 0 {
                return Ok(r);
            }
            let f = rechazo(e, &format!("la orden {:#010x}", orden));
            let ms = r.n32(espera_en);
            intentos += 1;
            if f.causa != Causa::Lleno || ms == 0 || intentos == 3 {
                return Err(f);
            }
            espera::pausa_ms(u64::from(ms.min(1000)));
        }
    }

    /// De las salidas de `cuales`, las que tienen algo enchufado.
    pub fn conectadas(&self, cuales: u32) -> Result<u32, Fallo> {
        let p = Datos::nuevos(0x10).con(&[(8, cuales)]);
        Ok(self.insistir(0x73_0108, &p, 0xc)?.n32(8) & cuales)
    }

    /// Qué salida muestra una cabeza ahora, o 0.
    pub fn activa(&self, cabeza: u32) -> Result<u32, Fallo> {
        Ok(self.dar(0x73_010c, &Datos::nuevos(0x10).con(&[(4, cabeza)]))?.n32(0xc))
    }
}

/// El canal AUX de una salida DisplayPort.
pub struct Auxiliar<'a> {
    pub o: &'a Ordenes,
    pub id: u32,
}

impl Aux for Auxiliar<'_> {
    fn transaccion(&mut self, orden: u8, direccion: u32, escribir: &[u8], leer: &mut [u8]) -> Result<Contestacion, Fallo> {
        let largo = escribir.len().max(leer.len()).min(canal_aux::MAXIMO);
        let mut p = Datos::nuevos(0x30).con(&[(4, self.id), (0x10, direccion)]);
        if largo == 0 {
            // Solo la dirección: el RM la quiere como escritura final.
            p.p8(8, 1);
            p.p32(0xc, u32::from(orden & 8));
        } else {
            p.p32(0xc, u32::from(orden));
            p.p32(0x24, largo as u32 - 1);
            p.poner(0x14, &escribir[..escribir.len().min(largo)]);
        }
        let r = self.o.insistir(0x73_1341, &p, 0x2c)?;
        let codigo = r.n32(0x28);
        if codigo == 3 {
            return Err(Fallo::plazo("que el monitor conteste por AUX"));
        }
        if codigo > 0xf {
            return Err(Fallo::protocolo(format!("el RM no aceptó la transacción AUX {:#x} en {:#x}", orden, direccion)));
        }
        let hechos = (r.n32(0x24) as usize).min(largo);
        if leer.is_empty() {
            return Ok(Contestacion { codigo: codigo as u8, bytes: if hechos == 0 { largo } else { hechos } });
        }
        let hechos = hechos.min(leer.len());
        for (n, b) in leer[..hechos].iter_mut().enumerate() {
            *b = r.n8(0x14 + n);
        }
        Ok(Contestacion { codigo: codigo as u8, bytes: hechos })
    }
}

/// `enlace`: 1 es el A, 2 el B y 3 los dos.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protocolo {
    Tmds { enlace: u8 },
    Dp { enlace: u8 },
}

/// Un enlace DisplayPort entrenado.
#[derive(Clone, Copy, Debug)]
pub struct Entrenado {
    pub enlace: Enlace,
    pub mst: bool,
    pub mejorado: bool,
    /// Se le encendió el descompresor al monitor.
    pub comprimido: bool,
}

/// Lo que se sabe del monitor DisplayPort y del camino hasta él.
struct Camino {
    capacidades: Capacidades,
    limites: Limites,
    repetidores: u8,
    /// Puede seguir ajustando después de entrenado.
    ajuste_despues: bool,
}

/// Una manera de salir por un conector: un USB-C o un DP++ tienen una por
/// DisplayPort y otra por TMDS.
pub struct Via {
    /// Su bit entre las salidas del RM.
    pub id: u32,
    pub protocolo: Protocolo,
    /// Símbolos por segundo que alcanza la gráfica por DisplayPort, en miles.
    velocidad_khz: u32,
    pub admite_mst: bool,
    /// Pide más margen en la cola de cada línea.
    mas_margen: bool,
    pub codificador: Option<u32>,
    pub entrenado: Option<Entrenado>,
}

/// Un lugar donde se enchufa un monitor.
pub struct Toma {
    pub numero: u32,
    pub tipo: TipoConector,
    pub vias: Vec<Via>,
}

fn tipo(v: u32) -> TipoConector {
    match v {
        0x00 => TipoConector::Vga,
        0x30 | 0x31 | 0x38 | 0x39 => TipoConector::Dvi,
        0x40 => TipoConector::Lvds,
        0x46 | 0x48 | 0x64 | 0x65 => TipoConector::DisplayPort,
        0x47 => TipoConector::Edp,
        0x61 | 0x63 => TipoConector::Hdmi,
        0x71 | 0x74 => TipoConector::UsbC,
        0x72 => TipoConector::Dsi,
        0x70 => TipoConector::Virtual,
        _ => TipoConector::Otro,
    }
}

/// Las tomas de la gráfica, y qué salidas quedaron fuera y por qué.
pub fn tomas(o: &Ordenes) -> Result<(Vec<Toma>, Vec<String>), Fallo> {
    let mut lista: Vec<Toma> = Vec::new();
    let mut notas = Vec::new();
    let hay = o.dar(0x73_0107, &Datos::nuevos(0xc)).map_err(|f| f.en("qué salidas tiene la gráfica"))?.n32(4);
    for id in (0..32).map(|n| 1u32 << n).filter(|b| hay & b != 0) {
        let via = match Via::leer(o, id) {
            Ok(v) => v,
            Err(f) => {
                notas.push(format!("la salida {:#x} no se usa: {}", id, f));
                continue;
            }
        };
        let c = o.dar(0x73_0250, &Datos::nuevos(0x48).con(&[(4, id)]))?;
        // Las salidas que no dicen conector se numeran aparte.
        let (numero, tipo) = if c.n32(0x10) == 0 {
            (0x40 + id.trailing_zeros(), TipoConector::Otro)
        } else {
            (1 + (c.n32(0x14) & 0x1f), tipo(c.n32(0x18)))
        };
        match lista.iter_mut().find(|t| t.numero == numero) {
            Some(t) => t.vias.push(via),
            None => lista.push(Toma { numero, tipo, vias: alloc::vec![via] }),
        }
    }
    lista.sort_by_key(|t| t.numero);
    Ok((lista, notas))
}

impl Via {
    fn leer(o: &Ordenes, id: u32) -> Result<Via, Fallo> {
        let r = o.dar(0x73_028b, &Datos::nuevos(0x38).con(&[(4, id)]))?;
        let protocolo = match (r.n32(0xc), r.n32(0x10)) {
            (2, 1) => Protocolo::Tmds { enlace: 1 },
            (2, 2) => Protocolo::Tmds { enlace: 2 },
            (2, 5) => Protocolo::Tmds { enlace: 3 },
            (2, 8) => Protocolo::Dp { enlace: 1 },
            (2, 9) => Protocolo::Dp { enlace: 2 },
            (t, p) => return Err(Fallo::no_soportado(&format!("una salida de tipo {} y protocolo {:#x}", t, p))),
        };
        let mut v = Via { id, protocolo, velocidad_khz: 0, admite_mst: false, mas_margen: false, codificador: None, entrenado: None };
        if v.es_dp() {
            let c = o.dar(0x73_1369, &Datos::nuevos(0x40).con(&[(4, u32::MAX)]))?;
            v.velocidad_khz = match c.n32(8) & 7 {
                1 => 162_000,
                2 => 270_000,
                3 => 540_000,
                4 => 810_000,
                n => return Err(Fallo::protocolo(format!("DisplayPort a una velocidad desconocida ({})", n))),
            };
            v.admite_mst = c.n8(0x18) != 0;
            v.mas_margen = c.n8(0x1a) != 0;
        }
        Ok(v)
    }

    pub fn es_dp(&self) -> bool {
        matches!(self.protocolo, Protocolo::Dp { .. })
    }

    pub fn aux<'a>(&self, o: &'a Ordenes) -> Auxiliar<'a> {
        Auxiliar { o, id: self.id }
    }

    pub fn edid(&self, o: &Ordenes) -> Result<Vec<u8>, Fallo> {
        if self.es_dp() {
            let mut aux = self.aux(o);
            return ddc::leer_edid(&mut DdcPorAux(&mut aux));
        }
        let r = o.dar(0x73_0245, &Datos::nuevos(0x810).con(&[(4, self.id)])).map_err(|f| f.en("el EDID"))?;
        let largo = r.n32(8) as usize;
        if largo < 128 || largo > 2048 {
            return Err(Fallo::protocolo(format!("el EDID mide {} bytes", largo)));
        }
        Ok((0..largo).map(|n| r.n8(0x10 + n)).collect())
    }

    /// Le da un codificador que no esté en `ocupados`; con `sonido`, uno que lo lleve.
    pub fn tomar_codificador(&mut self, o: &Ordenes, ocupados: u32, sonido: bool) -> Result<u32, Fallo> {
        if let Some(c) = self.codificador {
            return Ok(c);
        }
        let mut p = Datos::nuevos(0x50).con(&[(4, self.id), (0x4c, u32::from(sonido))]);
        p.p8(8, ocupados as u8);
        let r = o.dar(0x73_1152, &p).map_err(|f| f.en("pedir un codificador"))?;
        let c = (0..4u32)
            .find(|n| r.n32(0x28 + *n as usize * 8) & self.id != 0)
            .ok_or_else(|| Fallo::protocolo(format!("el RM no le dio codificador a la salida {:#x}", self.id)))?;
        self.codificador = Some(c);
        Ok(c)
    }

    /// Cómo se le dice al núcleo esta señal.
    pub fn senal_nucleo(&self, reloj_khz: u32, hdmi: bool) -> u32 {
        match self.protocolo {
            Protocolo::Tmds { enlace: 3 } if reloj_khz >= TMDS_SENCILLO_KHZ && !hdmi => 5,
            Protocolo::Tmds { enlace } if enlace & 1 != 0 => 1,
            Protocolo::Tmds { .. } => 2,
            Protocolo::Dp { enlace } if enlace & 1 != 0 => 8,
            Protocolo::Dp { .. } => 9,
        }
    }

    // --- HDMI -----------------------------------------------------------------------------

    /// El reloj TMDS más alto que admiten la gráfica y el monitor.
    pub fn tmds_maximo_khz(&self, monitor: Option<&Edid>) -> u32 {
        let doble = matches!(self.protocolo, Protocolo::Tmds { enlace: 3 });
        match monitor {
            Some(e) if e.es_hdmi() => e.reloj_tmds_maximo_khz().min(TMDS_MAXIMO_KHZ),
            _ if doble => TMDS_SENCILLO_KHZ * 2,
            _ => TMDS_SENCILLO_KHZ,
        }
    }

    /// `frl` es lo que se suma de HDMI 2.1; 0 en TMDS.
    pub fn encender_hdmi(&self, o: &Ordenes, monitor: &Edid, frl: u32) -> Result<(), Fallo> {
        let foro = monitor.cta.hdmi_forum;
        // El aleatorizado lo negocia el RM con el monitor.
        let caps = foro.map_or(0, |f| {
            u32::from(f.scdc && f.tmds_maximo_khz > 340_000) | u32::from(f.aleatorizado_bajo_340) << 1 | u32::from(f.scdc) << 2
        });
        o.dar(0x73_0293, &Datos::nuevos(0xc).con(&[(4, self.id), (8, caps | frl)]))?;
        let mut p = Datos::nuevos(0xc).con(&[(4, self.id)]);
        p.p8(8, 1);
        o.dar(0x73_0273, &p).map_err(|f| f.en("encender HDMI")).map(|_| ())
    }

    // --- DisplayPort ----------------------------------------------------------------------

    /// Los repetidores del cable, en modo que se entrenan uno por uno.
    fn repetidores(aux: &mut dyn Aux) -> (u8, [u8; 5]) {
        const REPETIDORES: u32 = 0xf_0000;
        const MODO: u32 = REPETIDORES + 3;
        let mut c = [0u8; 5];
        // Sin repetidores el monitor no contesta en esta dirección.
        if canal_aux::leer(aux, REPETIDORES, &mut c).is_err() || c[0] < 0x14 || c[2] == 0 {
            return (0, c);
        }
        if canal_aux::escribir(aux, MODO, &[0x55]).is_err() || c[2].count_ones() != 1 {
            return (0, c);
        }
        if canal_aux::escribir(aux, MODO, &[0xaa]).is_err() {
            let _ = canal_aux::escribir(aux, MODO, &[0x55]);
            return (0, c);
        }
        (c[2].leading_zeros() as u8 + 1, c)
    }

    fn mirar(&self, o: &Ordenes, interno: bool) -> Result<Camino, Fallo> {
        let mut aux = self.aux(o);
        let (repetidores, r) = if interno { (0, [0; 5]) } else { Via::repetidores(&mut aux) };
        let capacidades = Capacidades::leer(&mut aux, interno)?;
        let mut b = [0u8; 2];
        canal_aux::leer(&mut aux, 2, &mut b)?;
        let mut limites =
            Limites { carriles: 4, simbolo_khz: self.velocidad_khz, voltaje: 3, preenfasis: 3, patron3: true, patron4: true };
        if repetidores > 0 {
            if r[1] != 0 {
                limites.simbolo_khz = limites.simbolo_khz.min(u32::from(r[1]) * 27_000);
            }
            if r[4] & 0x1f != 0 {
                limites.carriles = limites.carriles.min(r[4] & 0x1f);
            }
        }
        Ok(Camino { capacidades, limites, repetidores, ajuste_despues: b[0] & 0x20 != 0 && b[1] & 0x80 == 0 })
    }

    /// Si un enlace de esta salida alcanza para un modo.
    pub fn alcanza_dp(&self, o: &Ordenes, interno: bool, reloj_khz: u32, bpp_16: u32, fec: bool) -> Result<bool, Fallo> {
        let c = self.mirar(o, interno)?;
        Ok(!enlace::candidatos(&c.capacidades, &c.limites, reloj_khz, bpp_16, fec).is_empty())
    }

    /// Las capacidades del monitor, para decidir.
    pub fn capacidades_dp(&self, o: &Ordenes, interno: bool) -> Result<Capacidades, Fallo> {
        Capacidades::leer(&mut self.aux(o), interno)
    }

    /// Entrena el enlace con el primero que alcance y funcione; con `mst`, el
    /// más ancho que haya. `comprimido` pide además la corrección de errores y
    /// enciende el descompresor del monitor.
    pub fn entrenar(
        &mut self,
        o: &Ordenes,
        interno: bool,
        reloj_khz: u32,
        bpp_16: u32,
        comprimido: bool,
        mst: bool,
    ) -> Result<Entrenado, Fallo> {
        let mut aux = self.aux(o);
        enlace::despertar(&mut aux)?;
        let c = self.mirar(o, interno)?;
        let pedido = if mst { 0 } else { reloj_khz };
        let candidatos = enlace::candidatos(&c.capacidades, &c.limites, pedido, bpp_16, comprimido);
        if candidatos.is_empty() {
            return Err(Fallo::no_soportado(&format!(
                "{} kHz a {}/16 bits por píxel por este DisplayPort ({})",
                reloj_khz,
                bpp_16,
                c.capacidades.describir()
            )));
        }
        if c.capacidades.velocidades.iter().any(|v| v.indice.is_some()) {
            // La tabla del panel: cada velocidad en su lugar, en pasos de 200 kb/s.
            let mut p = Datos::nuevos(0x2c).con(&[(4, self.id)]);
            for v in &c.capacidades.velocidades {
                if let Some(n) = v.indice.filter(|n| *n < 8) {
                    p.p16(8 + usize::from(n) * 2, (v.simbolo_khz / 20) as u16);
                }
            }
            o.dar(0x73_1377, &p)?;
        }
        let mut fallos = String::new();
        for e in candidatos {
            match self.entrenar_uno(o, &c, &e, mst).and_then(|_| enlace::sano(&mut aux, &e)) {
                Ok(()) => {
                    let t = Entrenado { enlace: e, mst, mejorado: c.capacidades.mejorado, comprimido };
                    self.entrenado = Some(t);
                    // Desde aquí está encendido: apagarlo es de `soltar`.
                    if e.fec {
                        let p = Datos::nuevos(0xc).con(&[(4, self.id), (8, 1)]);
                        o.dar(0x73_137a, &p).map_err(|f| f.en("encender la corrección de errores"))?;
                    }
                    if comprimido {
                        enlace::descomprimir(&mut aux, true)?;
                    }
                    return Ok(t);
                }
                Err(f) => fallos.push_str(&format!("\n{:?}: {}", e, f)),
            }
        }
        self.entrenado = None;
        Err(Fallo::protocolo(format!("ningún enlace DisplayPort se pudo entrenar:{}", fallos)))
    }

    fn entrenar_uno(&self, o: &Ordenes, c: &Camino, e: &Enlace, mst: bool) -> Result<(), Fallo> {
        // La corrección de errores se le anuncia al monitor antes de entrenar.
        if e.fec {
            canal_aux::escribir(&mut self.aux(o), FEC_LISTO, &[1])?;
        }
        // Del repetidor más lejano al monitor, que es el 0.
        for blanco in (0..=c.repetidores).rev() {
            let despues = blanco == 0 && c.ajuste_despues;
            let orden = enlace_orden(mst, c.capacidades.mejorado, despues) | u32::from(e.fec) << 15;
            self.mandar_enlace(o, orden, e.carriles, e.velocidad.codigo(), blanco)
                .map_err(|f| f.en(&format!("entrenar el tramo {} del cable", blanco)))?;
        }
        Ok(())
    }

    fn mandar_enlace(&self, o: &Ordenes, orden: u32, carriles: u8, codigo: u8, blanco: u8) -> Result<(), Fallo> {
        let datos = u32::from(carriles) | u32::from(codigo) << 8 | u32::from(blanco) << 19;
        let r = o.insistir(0x73_1343, &Datos::nuevos(0x1c).con(&[(4, self.id), (8, orden), (0xc, datos)]), 0x14)?;
        let mal = r.n32(0x10);
        if mal == 0 {
            return Ok(());
        }
        let nombres = [(4, "reloj"), (5, "igualación"), (6, "repetidor"), (7, "corrección de errores"), (30, "parámetros"), (31, "entrenamiento")];
        let cuales: Vec<&str> = nombres.iter().filter(|(b, _)| mal >> b & 1 != 0).map(|(_, n)| *n).collect();
        Err(Fallo::protocolo(format!("el enlace falló en {:?} ({:#010x})", cuales, mal)))
    }

    /// Cómo se llena cada línea del enlace con una señal sola.
    pub fn configurar_flujo(&self, o: &Ordenes, cabeza: u32, m: &Modo, bpp_16: u32, comprimido: bool) -> Result<(), Fallo> {
        let t = self.entrenado.ok_or_else(|| Fallo::protocolo("el enlace no está entrenado"))?;
        let (margen, h, v) = if comprimido {
            compresion::flujo(m, bpp_16, &t, self.mas_margen)?
        } else {
            flujo(m, bpp_16 / 16, &t, self.mas_margen)?
        };
        let mut p = self.flujo_base(cabeza)?;
        p.p32(0x18, h);
        p.p32(0x1c, v);
        p.p8(0x44, u8::from(t.mejorado));
        p.p32(0x48, 64);
        p.p32(0x4c, margen);
        o.dar(0x73_1362, &p).map_err(|f| f.en("configurar el flujo DisplayPort")).map(|_| ())
    }

    fn flujo_base(&self, cabeza: u32) -> Result<Datos, Fallo> {
        let c = self.codificador.ok_or_else(|| Fallo::protocolo("la salida no tiene codificador"))?;
        let segundo = matches!(self.protocolo, Protocolo::Dp { enlace: 2 });
        let mut p = Datos::nuevos(0x54).con(&[(4, cabeza), (8, c), (0xc, u32::from(segundo))]);
        p.p8(0x10, 1);
        Ok(p)
    }

    /// Las ranuras de un flujo MST: (primera, cuántas, PBN); `None` las suelta.
    pub fn configurar_ranuras(&self, o: &Ordenes, cabeza: u32, r: Option<(u8, u8, u16)>) -> Result<(), Fallo> {
        let t = self.entrenado.ok_or_else(|| Fallo::protocolo("el enlace no está entrenado"))?;
        let (desde, cuantas, pbn) = r.map_or((0, 0, 0), |(d, c, p)| (u32::from(d), u32::from(c), u32::from(p)));
        let por_ranura = t.enlace.velocidad.simbolo_khz * u32::from(t.enlace.carriles) / 54_000;
        let mut p = self.flujo_base(cabeza)?;
        p.p8(0x11, 1);
        p.p32(0x28, desde);
        p.p32(0x2c, (desde + cuantas).wrapping_sub(1));
        p.p32(0x30, pbn);
        p.p32(0x34, cuantas * por_ranura);
        o.dar(0x73_1362, &p).map_err(|f| f.en("configurar las ranuras MST")).map(|_| ())
    }

    /// Un número de salida para un monitor detrás de un concentrador.
    pub fn pedir_rama(&self, o: &Ordenes) -> Result<u32, Fallo> {
        let r = o.dar(0x73_135b, &Datos::nuevos(0x18).con(&[(4, self.id)])).map_err(|f| f.en("una salida MST"))?;
        match r.n32(0x10) {
            0 => Err(Fallo::protocolo("el RM no dio una salida MST")),
            n => Ok(n),
        }
    }

    /// Apaga la señal y devuelve el codificador.
    pub fn soltar(&mut self, o: &Ordenes) -> Result<(), Fallo> {
        let mut r = Ok(());
        if let Some(t) = self.entrenado.take() {
            // Un monitor que ya no está no contesta, y no hace falta que lo haga.
            let mut aux = self.aux(o);
            if t.comprimido {
                let _ = enlace::descomprimir(&mut aux, false);
            }
            if t.enlace.fec {
                let _ = canal_aux::escribir(&mut aux, FEC_LISTO, &[0]);
            }
            let _ = enlace::dormir(&mut aux);
            let orden = enlace_orden(t.mst, t.mejorado, false);
            r = self.mandar_enlace(o, orden, 0, t.enlace.velocidad.codigo(), 0).map_err(|f| f.en("apagar el enlace DisplayPort"));
        }
        self.codificador = None;
        r
    }

    // --- Sonido ---------------------------------------------------------------------------

    /// Le da al códec de sonido los datos del monitor y abre el paso.
    pub fn encender_sonido(&self, o: &Ordenes, id: u32, cabeza: u32, eld: &[u8]) -> Result<(), Fallo> {
        if eld.len() > 96 {
            return Err(Fallo::nuevo(Causa::Argumento, format!("los datos de sonido del monitor miden {} bytes", eld.len())));
        }
        let mut p = Datos::nuevos(0x78).con(&[(4, id), (8, eld.len() as u32), (0x70, 3), (0x74, cabeza)]);
        p.poner(0xc, eld);
        o.dar(0x73_1144, &p).map_err(|f| f.en("los datos de sonido del monitor"))?;
        self.pasar_sonido(o, id, true)
    }

    pub fn apagar_sonido(&self, o: &Ordenes, id: u32, cabeza: u32) -> Result<(), Fallo> {
        let r = self.pasar_sonido(o, id, false);
        o.dar(0x73_1144, &Datos::nuevos(0x78).con(&[(4, id), (0x74, cabeza)]))?;
        r
    }

    fn pasar_sonido(&self, o: &Ordenes, id: u32, si: bool) -> Result<(), Fallo> {
        let callar = |c: bool| -> Result<(), Fallo> {
            if self.es_dp() {
                o.dar(0x73_1359, &Datos::nuevos(0xc).con(&[(4, id), (8, u32::from(c))]))?;
            } else {
                let mut p = Datos::nuevos(0xc).con(&[(4, id)]);
                p.p8(8, u8::from(c));
                o.dar(0x73_0275, &p)?;
            }
            Ok(())
        };
        if !self.es_dp() {
            // El paquete de control general: 0x10 deja pasar el sonido y 0x01 lo calla.
            let mut p = Datos::nuevos(0x3c).con(&[(4, id), (8, 1), (0xc, 10)]);
            p.p8(0x15, 3);
            p.p8(0x18, if si { 0x10 } else { 0x01 });
            o.dar(0x73_0288, &p)?;
            return callar(!si);
        }
        if !si {
            callar(true)?;
        }
        let mut p = Datos::nuevos(0xc).con(&[(4, id)]);
        p.p8(8, u8::from(si));
        o.dar(0x73_1150, &p)?;
        if si { callar(false) } else { Ok(()) }
    }

    // --- Brillo ---------------------------------------------------------------------------

    /// El brillo por AUX, si el panel lo tiene.
    pub fn brillo_aux(&self, o: &Ordenes, configuracion: u8) -> Result<Option<panel::Brillo>, Fallo> {
        panel::Brillo::tomar(&mut self.aux(o), configuracion)
    }

    /// El brillo que maneja la gráfica, de 0 a 65535.
    pub fn brillo(&self, o: &Ordenes) -> Result<u16, Fallo> {
        let mut p = Datos::nuevos(0x10).con(&[(4, self.id)]);
        p.p8(0xd, 1);
        Ok((o.dar(0x73_0291, &p)?.n32(8).min(100) * 65_535 / 100) as u16)
    }

    pub fn fijar_brillo(&self, o: &Ordenes, brillo: u16) -> Result<(), Fallo> {
        // Un brillo pedido distinto de cero no apaga la luz.
        let ciento = (u32::from(brillo) * 100).div_ceil(65_535);
        let mut p = Datos::nuevos(0x10).con(&[(4, self.id), (8, ciento)]);
        p.p8(0xd, 1);
        o.dar(0x73_0292, &p).map(|_| ())
    }
}

/// Carriles y velocidad juntos, tramo por tramo.
fn enlace_orden(mst: bool, mejorado: bool, despues: bool) -> u32 {
    1 | 1 << 1 | u32::from(mst) << 4 | u32::from(mejorado) << 7 | u32::from(despues) << 10 | 1 << 13
}

/// Cuántos símbolos se juntan antes de mandar cada línea, y cuántos quedan
/// libres en los blanqueos horizontal y vertical. Los bits por punto van sin
/// comprimir, y las divisiones se hacen con cinco cifras de fracción.
fn flujo(m: &Modo, bpp: u32, t: &Entrenado, mas_margen: bool) -> Result<(u32, u32, u32), Fallo> {
    const P: u64 = 100_000;
    const TU: u64 = 64;
    let no = |que: &str| Fallo::no_soportado(&format!("{}×{} a {} kHz por DisplayPort: {}", m.ancho, m.alto, m.reloj_khz, que));
    let carriles = u64::from(t.enlace.carriles);
    let simbolos = u64::from(t.enlace.velocidad.simbolo_khz) * 1000;
    let puntos = u64::from(m.reloj_khz) * 1000;
    let (bpp, ancho) = (u64::from(bpp), u64::from(m.ancho));
    let blanqueo = u64::from(m.h_total).saturating_sub(ancho);
    if puntos == 0 || puntos * bpp >= 8 * simbolos * carriles {
        return Err(no("no cabe en el enlace"));
    }
    let (suma, minimo) = if mas_margen { (8, 22) } else { (2, 20) };
    let parte = puntos * bpp * P / (8 * simbolos * carriles);
    let resto = parte * TU * (P - parte) / P;
    let margen = suma + (2 * (bpp * P / (8 * carriles)) + resto) / P;
    if margen > 39 || margen > ancho * bpp / (8 * carriles) {
        return Err(no("la cola de la línea no alcanza"));
    }
    let falta = ancho % carriles;
    let relleno = if falta != 0 { (carriles - falta) * bpp } else { 0 };
    let marcas = 3 * 8 * carriles * if t.mejorado { 2 } else { 1 } + 3 * 8 * 4 + relleno;
    let ocupado = marcas * P / (8 * carriles) * puntos / simbolos / P + 12;
    if ocupado > blanqueo || ancho <= 60 {
        return Err(no("el blanqueo es demasiado corto"));
    }
    let (quita_h, quita_v) = match carriles {
        1 => (9, 39),
        2 => (6, 21),
        _ => (3, 12),
    };
    let h = ((blanqueo - ocupado) * simbolos / puntos).saturating_sub(1 + 3 + quita_h);
    let v = ((ancho - 40) * simbolos / puntos).saturating_sub(1 + quita_v);
    Ok((margen.max(minimo) as u32, h as u32, v as u32))
}

// --- Si la gráfica alcanza --------------------------------------------------------------------

/// Una cabeza encendida, para preguntar si alcanza el ancho de banda.
#[derive(Clone, Copy, Debug)]
pub struct Carga {
    pub cabeza: u32,
    pub modo: Modo,
    pub en_420: bool,
    /// Si alguna de sus ventanas puede llevar YCbCr.
    pub ycc: bool,
    /// Cuánto puede escalar cada una.
    pub escalas: [Escala; 2],
    pub dsc: Option<Compresion>,
}

const CALCULO: u32 = 0x0c37_2000;
const CLASE_CALCULO: u32 = 0xc372;

/// El objeto que hace la cuenta.
pub fn preparar_calculo(c: &Cliente) -> Result<(), Fallo> {
    c.crear(Cliente::APARATO, CALCULO, CLASE_CALCULO, &Datos::nuevos(0)).map(|_| ())
}

/// Le pregunta al RM si las cabezas de `cargas` caben a la vez.
pub fn caben(c: &Cliente, cargas: &[Carga]) -> Result<(), Fallo> {
    const UNO: u32 = 0x400;
    const SIN_PIN: u32 = 0x10;
    // Desde GB20x cada cabeza usa la baldosa de su número.
    let por_baldosas = c.rm.b.chip.generacion >= Generacion::Gb20x;
    let mut p = Datos::nuevos(0x800);
    p.p8(4, cargas.len() as u8);
    p.p8(5, cargas.len() as u8 * 2);
    for (n, g) in cargas.iter().enumerate().take(8) {
        let t = Tiempos::de(&g.modo);
        let (antes, despues) = t.quietas(g.modo.alto);
        let d = 8 + n * 0x5c;
        p.p8(d, g.cabeza as u8);
        for (lugar, v) in [
            (0x04, g.modo.reloj_khz),
            (0x08, t.total.0),
            (0x0c, t.total.1),
            (0x10, t.inicio_blanqueo.0),
            (0x14, t.inicio_blanqueo.1),
            (0x18, t.fin_blanqueo.0),
            (0x1c, t.fin_blanqueo.1),
            (0x20, 1),
            (0x2c, SIN_PIN),
            (0x34, SIN_PIN),
            (0x38, UNO),
            (0x3c, UNO),
        ] {
            p.p32(d + lugar, v);
        }
        p.p8(d + 0x40, 2);
        p.p16(d + 0x44, antes.min(0x7fff) as u16);
        p.p16(d + 0x46, despues.min(0x7fff) as u16);
        // Curva de salida entera y puntero de 256.
        p.p8(d + 0x48, 2);
        p.p8(d + 0x49, 8);
        if por_baldosas {
            p.p8(d + 0x4a, 1 << g.cabeza);
        }
        p.p8(d + 0x58, u8::from(g.en_420));
        if let Some(x) = &g.dsc {
            p.p8(d + 0x4b, 1);
            p.p16(d + 0x4c, x.bpp_16);
            p.p32(d + 0x50, 1 << u32::from(x.cortes.saturating_sub(1)).min(31));
            p.p32(d + 0x54, x.corte_ancho);
        }
        for (v, escala) in g.escalas.iter().enumerate() {
            let w = 0x2e8 + (n * 2 + v) * 0x24;
            for (lugar, x) in [
                (0x00, g.cabeza * 2 + v as u32),
                (0x04, g.cabeza),
                (0x08, 0xf | if g.ycc { 0x10 | 0x80 | 0x2000 } else { 0 }),
                // Lo que se lee de más a los lados, con lugar de sobra.
                (0x10, if *escala == Escala::IGUAL { g.modo.ancho + 22 } else { escala.puntos }),
                (0x14, escala.h.max(UNO)),
                (0x18, escala.v.max(UNO)),
            ] {
                p.p32(w + lugar, x);
            }
            p.p8(w + 0x1c, 2);
            p.p8(w + 0x1d, u8::from(escala.agranda));
            p.p8(w + 0x1f, 2);
            p.p8(w + 0x20, 2);
        }
    }
    let r = c.control(CALCULO, 0xc372_0101, &p).map_err(|f| f.en("si alcanza el ancho de banda"))?;
    if r.n8(0x770) == 0 {
        return Err(Fallo::no_soportado(&format!("estas pantallas a la vez: no alcanza el ancho de banda de la gráfica ({:?})", cargas)));
    }
    Ok(())
}
