//! Varios monitores por un solo DisplayPort (MST): la red de concentradores de
//! cada conector, qué monitores cuelgan de ella y qué parte del enlace lleva
//! cada uno.

use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;

use pantalla::mst::{self, Red};

use super::conector::Conexion;
use super::dp::{self, Enlace};
use super::panel::{Canal, fallo};
use super::registros::*;
use super::{Cabeza, MotorPantalla};
use crate::atom::Atom;
use crate::interfaz::{Modo, R, Registros};
use controlador::Fallo;

/// Los monitores de una red se numeran desde aquí; un número no se repite.
pub const PRIMERA_RAMA: usize = 1000;
/// Los flujos que caben en la tabla del transmisor que se usa.
const FLUJOS: usize = 4;

/// La red abierta en un conector.
pub struct Tendida {
    conector: usize,
    red: Red,
    /// El número de cada monitor y los puertos por los que se llega.
    ramas: Vec<(usize, Vec<u8>)>,
}

/// La parte del enlace que lleva la imagen de un monitor de la red.
#[derive(Clone, Debug)]
pub struct Flujo {
    pub camino: Vec<u8>,
    /// Lo que pide el modo, en PBN.
    pub pbn: u16,
    pub sonido: bool,
    /// 0: todavía no tiene nada reservado.
    canal: Cell<u8>,
    desde: Cell<u8>,
    ranuras: Cell<u8>,
}

/// Lo que cambió al mirar las redes.
#[derive(Default)]
pub struct Novedad {
    /// Aparecieron o se fueron monitores, o se apagó una salida suya.
    pub cambio: bool,
    pub notas: Vec<String>,
}

/// PBN de un modo con esos bits por color, en RGB.
fn pide(modo: &Modo, bits: u8) -> u16 {
    mst::ancho(modo.reloj_khz, u32::from(bits) * 3 * 16)
}

/// Las ranuras de cada trama que hacen falta: enteras y su fracción de 26 bits.
fn razon(e: &Enlace, pbn: u16) -> (u32, u32) {
    let por_ranura = (u64::from(e.simbolo_khz()) * u64::from(e.carriles)).max(1);
    let total = u64::from(pbn) * 54_000;
    let (x, y) = (total / por_ranura, ((total % por_ranura) << 26).div_ceil(por_ranura));
    ((x + (y >> 26)) as u32, (y & 0x3ff_ffff) as u32)
}

fn enteras(e: &Enlace, pbn: u16) -> u32 {
    let (x, y) = razon(e, pbn);
    x + u32::from(y != 0)
}

/// Cuánto del enlace lleva el codificador `fe` en cada trama.
fn ritmo(p: Puerto, fe: usize, (x, y): (u32, u32)) -> R<()> {
    p.e(inst(DP_RITMO, PASO_DIG, fe), y | x << 26);
    p.espera("cambiar el ritmo del flujo", inst(DP_RITMO_ESTADO, PASO_DIG, fe), 1, 0, 100_000).map(drop)
}

/// Qué codificador va en cada tramo de ranuras; entra con un aviso que el
/// concentrador ve al mismo tiempo.
fn tabla(p: Puerto, fisico: usize, flujos: &[(usize, u8)]) -> R<()> {
    let d = |r| inst(r, PASO_DIG, fisico);
    let campo = |k: usize| flujos.get(k).map_or(0, |&(fe, n)| fe as u32 & 7 | u32::from(n & 0x3f) << 8);
    const CAMPO: u32 = 7 | 0x3f << 8;
    for k in 0..FLUJOS / 2 {
        p.c(d(DP_RANURAS + k as u32), CAMPO | CAMPO << 16, campo(2 * k) | campo(2 * k + 1) << 16);
    }
    p.c(d(DP_RANURAS_CAMBIAR), 3, 1);
    p.pausa(10);
    p.espera("cambiar el reparto del enlace", d(DP_RANURAS_CAMBIAR), 3 | 1 << 8, 0, 100_000).map(drop)
}

impl MotorPantalla {
    /// El conector y el camino de un monitor de una red.
    fn rama(&self, id: usize) -> Option<(usize, Vec<u8>)> {
        self.redes.borrow().iter().find_map(|t| t.ramas.iter().find(|r| r.0 == id).map(|r| (t.conector, r.1.clone())))
    }

    /// Los monitores de todas las redes: su número, su conector y su camino.
    pub(super) fn ramas(&self) -> Vec<(usize, usize, Vec<u8>)> {
        self.redes.borrow().iter().flat_map(|t| t.ramas.iter().map(|r| (r.0, t.conector, r.1.clone()))).collect()
    }

    pub(super) fn con_red_abierta(&self, conector: usize) -> bool {
        self.redes.borrow().iter().any(|t| t.conector == conector)
    }

    /// El conector de la placa por el que se llega a `id`.
    pub(super) fn de_la_placa(&self, id: usize) -> R<usize> {
        if id < PRIMERA_RAMA {
            return Ok(id);
        }
        self.rama(id).map(|r| r.0).ok_or_else(|| falla!("el monitor {} ya no cuelga de ningún concentrador", id))
    }

    /// Hace algo con la red por la que se llega al monitor `id`.
    fn en_su_red<T>(&self, p: Puerto, id: usize, hacer: impl FnOnce(&mut Red, &mut Canal, &[u8]) -> Result<T, Fallo>) -> R<T> {
        let (padre, camino) = self.rama(id).ok_or_else(|| falla!("el monitor {} ya no cuelga de ningún concentrador", id))?;
        let conexion = self.conexion(padre)?;
        let mut redes = self.redes.borrow_mut();
        let t = redes.iter_mut().find(|t| t.conector == padre).ok_or_else(|| falla!("el conector {} no tiene red", padre))?;
        hacer(&mut t.red, &mut Canal(p, conexion), &camino).map_err(fallo)
    }

    /// El EDID de un monitor de una red.
    pub(super) fn edid_de_rama(&self, p: Puerto, id: usize) -> R<Vec<u8>> {
        self.en_su_red(p, id, |red, aux, camino| red.edid(aux, camino))
    }

    /// Un byte del DPCD de un monitor de una red.
    pub(super) fn dpcd_de_rama(&self, p: Puerto, id: usize, direccion: u32) -> R<u8> {
        let mut b = [0u8];
        self.en_su_red(p, id, |red, aux, camino| red.leer_dpcd(aux, camino, direccion, &mut b))?;
        Ok(b[0])
    }

    /// Las otras salidas que van por el mismo transmisor, en su orden.
    fn hermanas(&self, id: usize, fisico: usize) -> Vec<(&Cabeza, &Flujo)> {
        let mut v: Vec<_> = self
            .cabezas
            .iter()
            .filter(|k| k.conector != id && k.camino.conexion.fisico == fisico)
            .filter_map(|k| k.camino.mst.as_ref().map(|f| (k, f)))
            .filter(|(_, f)| f.canal.get() != 0)
            .collect();
        v.sort_by_key(|(_, f)| f.desde.get());
        v
    }

    /// El enlace que ya entrenó otra salida del mismo transmisor.
    pub(super) fn enlace_comun(&self, c: &Cabeza) -> Option<Enlace> {
        self.hermanas(c.conector, c.camino.conexion.fisico).first().and_then(|(k, _)| k.camino.enlace)
    }

    /// El flujo que pide un modo en un monitor de una red.
    pub(super) fn flujo_para(&self, id: usize, modo: &Modo, bits: u8, sonido: bool) -> Option<Flujo> {
        let (_, camino) = self.rama(id)?;
        Some(Flujo { camino, pbn: pide(modo, bits), sonido, canal: Cell::new(0), desde: Cell::new(0), ranuras: Cell::new(0) })
    }

    /// El modo cabe en lo que dejan libre los demás y en todo el camino.
    pub(super) fn cabe_en_la_red(&self, p: Puerto, id: usize, modo: &Modo, bits: u8) -> R<()> {
        let c = self.conexion(id)?;
        let hermanas = self.hermanas(id, c.fisico);
        let e = match hermanas.first().and_then(|(k, _)| k.camino.enlace) {
            Some(e) => e,
            None => dp::capacidades(p, c)?.maximo,
        };
        let pbn = pide(modo, bits);
        let usadas: u32 = hermanas.iter().map(|(_, f)| u32::from(f.ranuras.get())).sum();
        let n = enteras(&e, pbn);
        if usadas + n > u32::from(mst::RANURAS) || hermanas.len() >= FLUJOS {
            return Err(falla!(
                "no soportado: el modo pide {} de las {} partes del enlace {:?} y ya hay {} en uso por {} monitores",
                n, mst::RANURAS, e, usadas, hermanas.len()
            ));
        }
        let ancho = self.en_su_red(p, id, |red, aux, camino| red.ancho_camino(aux, camino))?;
        if pbn > ancho.total {
            return Err(falla!("no soportado: el modo pide {} PBN y por los concentradores caben {}", pbn, ancho.total));
        }
        Ok(())
    }

    /// Le da a la salida su parte del enlace ya entrenado, en la gráfica y en
    /// todos los concentradores hasta el monitor. Va antes de mandar video.
    pub(super) fn reservar(&self, p: Puerto, c: &Cabeza) -> R<()> {
        let (Some(f), Some(e)) = (&c.camino.mst, &c.camino.enlace) else { return Ok(()) };
        let (fe, fisico) = (c.camino.fe, c.camino.conexion.fisico);
        let hermanas = self.hermanas(c.conector, fisico);
        let usadas: u32 = hermanas.iter().map(|(_, f)| u32::from(f.ranuras.get())).sum();
        let n = enteras(e, f.pbn);
        if n == 0 || usadas + n > u32::from(mst::RANURAS) || hermanas.len() >= FLUJOS {
            return Err(falla!("el flujo pide {} partes del enlace {:?} y ya hay {} en uso por {} monitores", n, e, usadas, hermanas.len()));
        }
        let (n, desde) = (n as u8, 1 + usadas as u8);
        let canal = (1..=mst::RANURAS).find(|k| hermanas.iter().all(|(_, f)| f.canal.get() != *k)).unwrap_or(1);
        let mut flujos: Vec<_> = hermanas.iter().map(|(k, f)| (k.camino.fe, f.ranuras.get())).collect();
        flujos.push((fe, n));
        self.en_su_red(p, c.conector, |red, aux, camino| {
            red.energia(aux, camino, true)?;
            mst::repartir(aux, canal, desde, n)
        })?;
        f.canal.set(canal);
        f.desde.set(desde);
        f.ranuras.set(n);
        tabla(p, fisico, &flujos)?;
        self.en_su_red(p, c.conector, |red, aux, camino| {
            mst::esperar_cambio(aux)?;
            red.reservar_camino(aux, camino, canal, f.pbn, f.sonido)
        })?;
        ritmo(p, fe, razon(e, f.pbn))
    }

    /// Suelta la parte del enlace de una salida que ya no manda video, y corre
    /// las que venían detrás.
    pub(super) fn devolver_parte(&self, p: Puerto, c: &Cabeza) -> R<()> {
        let Some(f) = &c.camino.mst else { return Ok(()) };
        let canal = f.canal.replace(0);
        if canal == 0 {
            return Ok(());
        }
        let fisico = c.camino.conexion.fisico;
        let (desde, n) = (f.desde.get(), f.ranuras.get());
        let hermanas = self.hermanas(c.conector, fisico);
        let r = ritmo(p, c.camino.fe, (0, 0));
        // Si ya se desenchufó no hay con quién hablar.
        let hay = c.camino.conexion.responde(p);
        let avisado = if hay {
            // Un monitor que se fue ya no tiene camino, pero sus ranuras siguen dadas.
            let soltado = match self.rama(c.conector) {
                Some(_) => self.en_su_red(p, c.conector, |red, aux, camino| red.reservar_camino(aux, camino, canal, 0, false)),
                None => Ok(()),
            };
            mst::repartir(&mut Canal(p, &c.camino.conexion), canal, desde, 0).map_err(fallo).and(soltado)
        } else {
            Ok(())
        };
        let mut corridas = Ok(());
        for (_, f) in hermanas.iter().filter(|(_, f)| f.desde.get() > desde) {
            f.desde.set(f.desde.get().saturating_sub(n));
            if hay && corridas.is_ok() {
                corridas = mst::repartir(&mut Canal(p, &c.camino.conexion), f.canal.get(), f.desde.get(), f.ranuras.get()).map_err(fallo);
            }
        }
        let flujos: Vec<_> = hermanas.iter().map(|(k, f)| (k.camino.fe, f.ranuras.get())).collect();
        let cambiada = tabla(p, fisico, &flujos);
        let visto = if hay {
            let visto = mst::esperar_cambio(&mut Canal(p, &c.camino.conexion)).map_err(fallo);
            match self.rama(c.conector) {
                Some(_) => self.en_su_red(p, c.conector, |red, aux, camino| red.energia(aux, camino, false)).and(visto),
                None => visto,
            }
        } else {
            Ok(())
        };
        r.and(avisado).and(corridas).and(cambiada).and(visto)
    }

    /// Vuelve un conector a un solo flujo.
    pub(super) fn cerrar_red(&self, p: Puerto, conector: usize) {
        let mut redes = self.redes.borrow_mut();
        let Some(i) = redes.iter().position(|t| t.conector == conector) else { return };
        let t = redes.remove(i);
        if let Some(c) = self.conexiones.get(conector) {
            // Si ya no está, no hay nada que cerrar.
            let _ = t.red.cerrar(&mut Canal(p, c));
        }
    }

    pub(super) fn cerrar_redes(&mut self, p: Puerto) {
        let cuales: Vec<usize> = self.redes.borrow().iter().map(|t| t.conector).collect();
        cuales.into_iter().for_each(|i| self.cerrar_red(p, i));
        self.mirados.clear();
    }

    /// Tras perder la energía: abre otra vez cada red. Un monitor que sigue
    /// conserva su número.
    pub(super) fn reabrir_redes(&mut self, p: Puerto) {
        self.mirados.clear();
        let antes = core::mem::take(self.redes.get_mut());
        for t in antes {
            let Some(c) = self.conexiones.get(t.conector) else { continue };
            let Some(sumideros) = sumideros(p, c) else { continue };
            let Ok(red) = Red::abrir(&mut Canal(p, c)) else { continue };
            self.mirados.push((t.conector, sumideros));
            self.redes.get_mut().push(Tendida { red, ..t });
            self.repasar(t.conector);
        }
    }

    /// Pone los números al día con los monitores que hay en la red; dice si cambió algo.
    fn repasar(&mut self, conector: usize) -> bool {
        let Some(t) = self.redes.get_mut().iter_mut().find(|t| t.conector == conector) else { return false };
        let caminos: Vec<Vec<u8>> = t.red.monitores().map(|m| m.camino.clone()).collect();
        let antes = t.ramas.len();
        t.ramas.retain(|r| caminos.contains(&r.1));
        let mut cambio = t.ramas.len() != antes;
        for camino in caminos {
            if !t.ramas.iter().any(|r| r.1 == camino) {
                t.ramas.push((self.siguiente, camino));
                self.siguiente += 1;
                cambio = true;
            }
        }
        cambio
    }

    /// Apaga las salidas de monitores que ya no están en ninguna red.
    fn apagar_perdidas(&mut self, p: Puerto, atom: &mut Atom, n: &mut Novedad) {
        while let Some(i) = self.cabezas.iter().position(|c| c.camino.mst.is_some() && self.rama(c.conector).is_none()) {
            let c = self.cabezas.remove(i);
            n.cambio = true;
            // El concentrador ya no la conoce: solo cuenta que la gráfica termine.
            let _ = self.apagar_cabeza(p, atom, &c);
        }
    }

    /// Mira los DisplayPort: abre la red de un concentrador con varios
    /// monitores recién enchufado, quita la de uno que se fue y sigue sus
    /// avisos. Sin nada nuevo solo lee los pines y, por red, dos registros.
    pub fn mirar_redes(&mut self, regs: &dyn Registros, atom: &mut Atom) -> Novedad {
        let p = Puerto::nuevo(regs);
        let mut n = Novedad::default();
        for i in 0..self.conexiones.len() {
            let c = self.conexiones[i];
            if !c.es_dp() || c.es_panel() || c.linea.is_none() {
                continue;
            }
            let hay = c.responde(p);
            if self.con_red_abierta(i) {
                // Un concentrador que se reinició ya no está en este modo.
                let sigue = hay && c.dpcd_leer(p, 0x111, 1).map_or(true, |v| v[0] & 1 != 0);
                if !sigue {
                    // Las salidas se apagan con la red todavía anotada.
                    while let Some(k) = self.cabezas.iter().position(|k| k.camino.mst.is_some() && k.camino.conexion.fisico == c.fisico) {
                        let k = self.cabezas.remove(k);
                        let _ = self.apagar_cabeza(p, atom, &k);
                    }
                    self.cerrar_red(p, i);
                    self.mirados.retain(|m| m.0 != i);
                    n.cambio = true;
                } else if let Err(f) = self.atender_red(p, atom, i, &mut n) {
                    n.notas.push(alloc::format!("red del conector {}: {}", i, f));
                }
                continue;
            }
            if !hay {
                self.mirados.retain(|m| m.0 != i);
                continue;
            }
            if self.mirados.iter().any(|m| m.0 == i) {
                continue;
            }
            // Si no contesta por AUX es un adaptador pasivo.
            let sumideros = sumideros(p, &c);
            self.mirados.push((i, sumideros.unwrap_or(0)));
            if let Some(s) = sumideros {
                if let Err(f) = self.abrir_red(p, atom, i, s, &mut n) {
                    n.notas.push(alloc::format!("concentrador en el conector {}: {}", i, f));
                }
            }
        }
        if n.cambio {
            if let Err(f) = self.contar(p, self.cabezas.len()) {
                n.notas.push(f.texto);
            }
        }
        n
    }

    fn abrir_red(&mut self, p: Puerto, atom: &mut Atom, i: usize, sumideros: u8, n: &mut Novedad) -> R<()> {
        let c = self.conexiones[i];
        let encendida = self.cabezas.iter().position(|k| k.conector == i);
        if encendida.is_some() && sumideros < 2 {
            // Un solo monitor ya se ve: se queda como está.
            return Ok(());
        }
        let antes = encendida.map(|k| self.cabezas.remove(k));
        if let Some(k) = &antes {
            let _ = self.apagar_cabeza(p, atom, k);
        }
        let falta = match Red::abrir(&mut Canal(p, &c)) {
            Ok(red) if red.monitores().count() >= 2 => {
                self.redes.get_mut().push(Tendida { conector: i, red, ramas: Vec::new() });
                self.repasar(i);
                n.cambio = true;
                return Ok(());
            }
            // Con uno solo no hace falta repartir nada.
            Ok(red) => red.cerrar(&mut Canal(p, &c)).map_err(fallo),
            Err(f) => {
                let _ = c.dpcd_escribir(p, 0x111, &[0]);
                Err(fallo(f))
            }
        };
        if let Some(mut k) = antes {
            let r = self.encender_cabeza(p, atom, &mut k);
            self.cabezas.push(k);
            r?;
        }
        falta
    }

    /// Sigue los avisos de una red y, si perdió el enlace, enciende otra vez
    /// todo lo que iba por él.
    fn atender_red(&mut self, p: Puerto, atom: &mut Atom, i: usize, n: &mut Novedad) -> R<()> {
        let c = self.conexiones[i];
        let cambio = match self.redes.get_mut().iter_mut().find(|t| t.conector == i) {
            Some(t) => t.red.atender(&mut Canal(p, &c)).map_err(fallo)?,
            None => return Ok(()),
        };
        if cambio {
            n.cambio |= self.repasar(i);
            self.apagar_perdidas(p, atom, n);
        }
        let enlace = self.cabezas.iter().find(|k| k.camino.mst.is_some() && k.camino.conexion.fisico == c.fisico).and_then(|k| k.camino.enlace);
        let Some(Err(perdido)) = enlace.map(|e| dp::sano(p, &c, &e)) else { return Ok(()) };
        n.notas.push(alloc::format!("{}; se enciende otra vez", perdido));
        let (suyas, otras): (Vec<_>, Vec<_>) =
            core::mem::take(&mut self.cabezas).into_iter().partition(|k| k.camino.mst.is_some() && k.camino.conexion.fisico == c.fisico);
        self.cabezas = otras;
        // El enlace se corta con la última, y la primera lo entrena de nuevo.
        for k in &suyas {
            let _ = self.apagar_cabeza(p, atom, k);
        }
        let mut fallo = Ok(());
        for mut k in suyas {
            let r = self.encender_cabeza(p, atom, &mut k);
            self.cabezas.push(k);
            fallo = fallo.and(r);
        }
        fallo
    }

    /// Llamó el monitor o el concentrador de un conector de la placa. Dice si
    /// era cosa de una red.
    pub(super) fn llamada_de_red(&mut self, p: Puerto, atom: &mut Atom, i: usize) -> R<Option<Novedad>> {
        let mut n = Novedad::default();
        if self.con_red_abierta(i) {
            self.atender_red(p, atom, i, &mut n)?;
            return Ok(Some(n));
        }
        let Some(&(_, antes)) = self.mirados.iter().find(|m| m.0 == i) else { return Ok(None) };
        let ahora = self.conexiones.get(i).and_then(|c| sumideros(p, c));
        if ahora.is_some_and(|s| s != antes) {
            // Hay más o menos monitores detrás: se mira de nuevo.
            self.mirados.retain(|m| m.0 != i);
            n.cambio = true;
            return Ok(Some(n));
        }
        Ok(None)
    }
}

/// Cuántos monitores dice tener detrás, si entiende de redes.
fn sumideros(p: Puerto, c: &Conexion) -> Option<u8> {
    let revision = c.dpcd_leer(p, 0, 1).ok()?[0];
    if revision < 0x12 || c.dpcd_leer(p, 0x21, 1).ok()?[0] & 1 == 0 {
        return None;
    }
    let v = c.dpcd_leer(p, 0x200, 1).ok()?[0];
    Some(v & 0x3f | (v & 0x80) >> 1)
}
