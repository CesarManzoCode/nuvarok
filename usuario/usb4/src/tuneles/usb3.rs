//! El túnel USB 3: une el xHCI del equipo con el concentrador del aparato.
//!
//! El del enrutador del equipo reparte su ancho con el xHCI: se le pide permiso
//! para mirar y cambiar lo asignado, y se le baja a lo que usa cuando un monitor
//! necesita el enlace. Gen T es el mismo túnel con adaptadores que dicen 20 Gbit/s.

use alloc::format;

use controlador::Fallo;

use super::{Banda, Clase, Estado, Tunel};
use crate::dominio::Dominio;
use crate::registros::{poner, sacar, tipo, usb3};
use crate::rutas::{Camino, Freno};
use crate::topologia::Ad;

const SALTO: u16 = 8;
const PRIORIDAD: u32 = 3;
const PESO: i32 = 2;
/// Lo que se le deja siempre en un enlace de USB4 v2, en Mbit/s.
const RESERVA_V2: i32 = 1500 * PESO;
/// Lo menos que se deja asignado para que los aparatos sigan respondiendo.
const MINIMO: i32 = 900;

/// La unidad del registro son bloques de `512 << escala` bytes por microtrama,
/// y hay 8000 microtramas por segundo.
fn a_mbits(bloques: u32, escala: u32) -> i32 {
    let bytes = (u64::from(bloques) * 512).checked_shl(escala).unwrap_or(u64::MAX);
    i32::try_from(bytes.saturating_mul(8000).saturating_add(500_000) / 1_000_000).unwrap_or(i32::MAX)
}

fn de_mbits(mbits: i32, escala: u32) -> u32 {
    let bytes = u64::from(mbits.max(0) as u32) * 1_000_000 / 8000;
    u32::try_from(bytes.div_ceil(512u64 << escala.min(40))).unwrap_or(u32::MAX)
}

fn leer_banda(v: u32, escala: u32) -> Banda {
    Banda { arriba: a_mbits(sacar(v, usb3::ANCHO_SUBIDA), escala), abajo: a_mbits(sacar(v, usb3::ANCHO_BAJADA), escala) }
}

impl Dominio {
    pub(crate) fn encender_usb3(&mut self, a: Ad, si: bool) -> Result<(), Fallo> {
        let r = self.de_protocolo(a, usb3::CS_0)?;
        self.escribir_ad(a, r, &[if si { usb3::CS_0_ENCENDIDO | usb3::CS_0_VALIDO } else { usb3::CS_0_VALIDO }])
    }

    pub(crate) fn usb3_encendido(&mut self, a: Ad) -> bool {
        self.de_protocolo(a, usb3::CS_0).and_then(|r| self.ad1(a, r)).is_ok_and(|v| v & usb3::CS_0_ENCENDIDO != 0)
    }

    /// La mayor velocidad de un adaptador, en Mbit/s.
    fn usb3_velocidad(&mut self, a: Ad) -> Result<i32, Fallo> {
        let r = self.de_protocolo(a, usb3::CS_4)?;
        let v = if sacar(self.ad1(a, r)?, usb3::CS_4_VELOCIDAD) == 1 { 20_000 } else { 10_000 };
        Ok(match self.topo.ad(a).banda_maxima {
            0 => v,
            tope => v.min(tope as i32),
        })
    }

    /// Hace algo con lo asignado mientras el xHCI del equipo no lo toca.
    fn usb3_con_permiso<T>(&mut self, a: Ad, como: impl FnOnce(&mut Dominio, u32) -> Result<T, Fallo>) -> Result<T, Fallo> {
        let base = self.de_protocolo(a, 0)?;
        let que = "el xHCI al ceder su ancho de banda";
        let r = self.cambiar_ad(a, base + usb3::CS_2, 0, usb3::CS_2_PEDIR).and_then(|()| {
            self.esperar_ad(a, que, base + usb3::CS_1, usb3::CS_1_ENTERADO, usb3::CS_1_ENTERADO, 1500, 50)
        });
        let r = r.and_then(|_| como(self, base));
        // Siempre se devuelve, o el xHCI se queda sin poder cambiarlo.
        let suelta = self
            .cambiar_ad(a, base + usb3::CS_2, usb3::CS_2_PEDIR, 0)
            .and_then(|()| self.esperar_ad(a, que, base + usb3::CS_1, usb3::CS_1_ENTERADO, 0, 1500, 50));
        if let Err(f) = suelta {
            self.anotar(format!("el adaptador USB 3 {} no soltó el permiso: {}", a.p, f));
        }
        r
    }

    fn usb3_usado(&mut self, a: Ad, base: u32) -> Result<Banda, Fallo> {
        let v = self.ad1(a, base + usb3::CS_1)?;
        let escala = self.ad1(a, base + usb3::CS_3)? & usb3::CS_3_ESCALA;
        Ok(leer_banda(v, escala))
    }

    fn usb3_escribir(&mut self, a: Ad, base: u32, b: Banda) -> Result<(), Fallo> {
        let mayor = b.arriba.max(b.abajo);
        let escala = (0..40).find(|e| de_mbits(mayor, *e) < 4096).unwrap_or(40);
        self.escribir_ad(a, base + usb3::CS_3, &[escala])?;
        let v = self.ad1(a, base + usb3::CS_2)?;
        let v = poner(v, usb3::ANCHO_SUBIDA, de_mbits(b.arriba, escala));
        self.escribir_ad(a, base + usb3::CS_2, &[poner(v, usb3::ANCHO_BAJADA, de_mbits(b.abajo, escala))])
    }

    /// Asigna `b`, o lo que ya usa si es más. Da lo que quedó.
    pub(super) fn usb3_asignar(&mut self, a: Ad, b: Banda) -> Result<Banda, Fallo> {
        self.usb3_con_permiso(a, |d, base| {
            let usado = d.usb3_usado(a, base)?;
            let b = Banda { arriba: b.arriba.max(usado.arriba), abajo: b.abajo.max(usado.abajo) };
            d.usb3_escribir(a, base, b)?;
            Ok(b)
        })
    }

    fn usb3_asignado(&mut self, a: Ad) -> Result<Banda, Fallo> {
        self.usb3_con_permiso(a, |d, base| {
            let v = d.ad1(a, base + usb3::CS_2)?;
            let escala = d.ad1(a, base + usb3::CS_3)? & usb3::CS_3_ESCALA;
            Ok(leer_banda(v, escala))
        })
    }

    /// Le baja lo asignado a lo que usa.
    pub(crate) fn usb3_ceder(&mut self, id: u32) -> Result<(), Fallo> {
        let Some(t) = self.tuneles.get(&id) else { return Ok(()) };
        if t.estado != Estado::Activo || self.topo.ruta(t.origen.e) != 0 {
            return Ok(());
        }
        let a = t.origen;
        let queda = self.usb3_con_permiso(a, |d, base| {
            let usado = d.usb3_usado(a, base)?;
            let b = Banda { arriba: usado.arriba.max(MINIMO), abajo: usado.abajo.max(MINIMO) };
            d.usb3_escribir(a, base, b)?;
            Ok(b)
        })?;
        if let Some(t) = self.tuneles.get_mut(&id) {
            t.asignado = queda;
        }
        Ok(())
    }

    /// Le vuelve a subir lo asignado hasta donde alcance `libre`.
    pub(crate) fn usb3_recuperar(&mut self, id: u32, libre: Banda) -> Result<(), Fallo> {
        let Some(t) = self.tuneles.get(&id) else { return Ok(()) };
        if t.estado != Estado::Activo || self.topo.ruta(t.origen.e) != 0 {
            return Ok(());
        }
        let (origen, destino, asignado) = (t.origen, t.destino, t.asignado);
        let tope = self.usb3_velocidad(destino)?.min(self.usb3_velocidad(origen)?) * 90 / 100;
        let quiere = Banda {
            arriba: tope.min(libre.arriba).max(asignado.arriba),
            abajo: tope.min(libre.abajo).max(asignado.abajo),
        };
        if quiere == asignado {
            return Ok(());
        }
        let queda = self.usb3_asignar(origen, quiere)?;
        if let Some(t) = self.tuneles.get_mut(&id) {
            t.asignado = queda;
        }
        Ok(())
    }

    /// Lo que hay que contarle al túnel del equipo, con lo que PCIe usa a su lado
    /// según sus pesos.
    pub(crate) fn usb3_consumido(&mut self, id: u32) -> Result<Banda, Fallo> {
        let Some(t) = self.tuneles.get(&id) else { return Ok(Banda::default()) };
        if t.estado == Estado::Apagado || self.topo.ruta(t.origen.e) != 0 {
            return Ok(Banda::default());
        }
        let (b, destino) = (t.asignado, t.destino);
        let peso = PESO + if self.permitidos.pcie { super::pcie::PESO } else { 0 };
        let mut b = Banda { arriba: b.arriba.saturating_mul(peso) / PESO, abajo: b.abajo.saturating_mul(peso) / PESO };
        if self.generacion_enlace(self.topo.subida(destino.e))? >= 4 {
            b = Banda { arriba: b.arriba.max(RESERVA_V2), abajo: b.abajo.max(RESERVA_V2) };
        }
        Ok(b)
    }

    pub(super) fn usb3_extremos(&mut self, t: &Tunel, si: bool) -> Result<(), Fallo> {
        self.encender_usb3(t.origen, si)?;
        if self.topo.ad(t.destino).es(tipo::USB3_ARRIBA) { self.encender_usb3(t.destino, si) } else { Ok(()) }
    }

    fn usb3_vestir(&self, camino: &mut Camino) {
        camino.prioridad = PRIORIDAD;
        camino.peso = PESO as u32;
        camino.freno = Freno::Interno;
        for s in &mut camino.saltos {
            let x = self.topo.ad(s.entrada);
            s.creditos = if self.reparte_creditos(s.entrada) {
                self.topo.ver(s.entrada.e).map_or(0, |e| e.creditos.usb3)
            } else if x.es_carril() {
                if x.unido { 32 } else { 16 }
            } else {
                7
            };
        }
    }

    /// Un túnel USB 3 sin encender, con lo que haya libre del enlace.
    pub(crate) fn usb3_nuevo(&mut self, abajo: Ad, arriba: Ad, libre: Banda) -> Result<Tunel, Fallo> {
        let mut t = Tunel::nuevo(Clase::Usb3, abajo, arriba);
        t.maximo = libre;
        if self.topo.ruta(abajo.e) == 0 {
            let tope = self.usb3_velocidad(abajo)?.min(self.usb3_velocidad(arriba)?) * 90 / 100;
            t.asignado = Banda { arriba: tope.min(libre.arriba), abajo: tope.min(libre.abajo) };
        }
        for (desde, hasta, nombre) in [(abajo, arriba, "USB 3 de bajada"), (arriba, abajo, "USB 3 de subida")] {
            match self.trazar((desde, SALTO), (hasta, SALTO), 0, nombre) {
                Ok(mut c) => {
                    self.usb3_vestir(&mut c);
                    t.caminos.push(c);
                }
                Err(f) => {
                    self.descartar_tunel(&mut t);
                    return Err(f);
                }
            }
        }
        Ok(t)
    }

    pub(super) fn usb3_descubrir(&mut self, abajo: Ad, apartar: bool) -> Result<Option<Tunel>, Fallo> {
        if !self.usb3_encendido(abajo) {
            return Ok(None);
        }
        let mut t = Tunel::nuevo(Clase::Usb3, abajo, abajo);
        let mut r = self.descubrir_ida_y_vuelta(abajo, SALTO, apartar, ["USB 3 de bajada", "USB 3 de subida"], &mut t);
        for c in &mut t.caminos {
            self.usb3_vestir(c);
        }
        if r.is_ok() && !(self.topo.ad(t.destino).es(tipo::USB3_ARRIBA) && self.usb3_encendido(t.destino)) {
            r = Err(Fallo::ausente("el otro extremo USB 3 encendido"));
        }
        if r.is_ok() && self.topo.ruta(abajo.e) == 0 {
            r = self.usb3_asignado(abajo).map(|b| t.asignado = b);
        }
        match r {
            Ok(()) => {
                t.estado = Estado::Activo;
                Ok(Some(t))
            }
            Err(f) => {
                self.desechar_tunel(t);
                Err(f)
            }
        }
    }
}

const _: () = assert!(RESERVA_V2 > MINIMO);
