//! El MAC (`MAC_CONTEXT`), que en 7000 a 9000 lleva también lo del enlace; su
//! unión con un canal, el reparto del aire y el tiempo reservado.

use alloc::format;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::fallo::Causa;
use controlador::familias::wifi::{Ancho, Banda, Canal, EstadoEstacion, Modo};
use intel_wifi::{Arma, Paq, en32};

use super::estaciones::COLA_GRUPO;
use crate::chip::{AGREGAR, CAMBIAR, Chip, NINGUNO, Oida, QUITAR};
use crate::enlaces::{ancho_fw, banda_fw, basicas, lugar_del_primario, parte, proteccion};
use crate::estaciones::{Clase, MAC_DIFUSION, MAC_GRUPO};

/// Qué recibir (`filter_flags`).
mod filtra {
    pub const TODO: u32 = 1 << 0;
    pub const CONTROL: u32 = 1 << 1;
    pub const GRUPO: u32 = 1 << 2;
    pub const BALIZAS: u32 = 1 << 6;
    pub const CON_FCS: u32 = 1 << 11;
    pub const SONDAS: u32 = 1 << 12;
}

/// Balizas que una estación puede dormir seguidas.
const ESCUCHA: u32 = 10;
const RANURA_CORTA: u32 = 1 << 4;
const PREAMBULO_CORTO: u32 = 1 << 5;
/// Mientras se hacen las claves, el Bluetooth cede el aire.
const PRISA: u32 = 1 << 5;
const LARGO_MAC: usize = 148;
/// Todo el aire, para repartir entre los canales.
const CUOTA: u32 = 128;
/// Hasta cuándo puede empezar el tiempo reservado, en TU.
const DEMORA: u32 = 500;
/// El reloj del chip, en µs.
const RELOJ: u32 = 0xa0_206c;

fn bit(fw: u8) -> u8 {
    1u8.checked_shl(u32::from(fw)).unwrap_or(0)
}

impl Chip {
    /// El firmware ya tiene el MAC de esa interfaz: el de un punto se le da cuando
    /// empieza a emitir.
    pub fn mac_puesta(&self, i: usize) -> bool {
        let x = &self.interfaces[i];
        self.nuevo() || x.i.modo != Modo::PuntoAcceso || self.viejo.puntos & bit(x.fw) != 0
    }

    pub fn mandar_mac_viejo(&mut self, i: usize, accion: u32) -> Result<(), Fallo> {
        if !self.mac_puesta(i) {
            return Ok(());
        }
        let fw = u32::from(self.interfaces[i].fw);
        if accion == QUITAR {
            return self.orden(0, 0x28, Arma::nueva().w(fw).w(QUITAR).hasta(LARGO_MAC)).map(drop);
        }
        // Un punto elige desde cuándo cuenta sus balizas al empezar.
        if accion == AGREGAR && self.interfaces[i].i.modo == Modo::PuntoAcceso {
            let hora = self.hora_de_balizas()?;
            if let Some(h) = self.viejo.horas.get_mut(fw as usize) {
                *h = hora;
            }
        }
        let hora = self.viejo.horas.get(fw as usize).copied().unwrap_or(0);
        let x = &self.interfaces[i];
        // Hay uno solo: la interfaz se hace con su enlace; al agregarla aún no está.
        let l = x.enlaces.first();
        let d = l.map(|l| l.datos.clone()).unwrap_or_default();
        let canal = l.and(self.canal_de(i, 0));
        let modo = x.i.modo;
        let mut a = Arma::nueva();
        a.w(fw).w(accion);
        a.w(match modo {
            Modo::Estacion => 5,
            Modo::PuntoAcceso => 8,
            Modo::Monitor => 2,
        });
        // Cada uno lleva su propio reloj de red.
        a.w(fw).bytes(&x.i.mac).h(0);
        let red = match modo {
            Modo::PuntoAcceso => x.i.mac,
            _ if d.bssid != [0; 6] => d.bssid,
            _ => [0xff; 6],
        };
        a.bytes(&red).h(0);
        let (cck, ofdm) = basicas(d.tasas_basicas);
        a.w(cck).w(ofdm);
        // `proteccion` la da con los bits de los más nuevos.
        let p = proteccion(&d, canal.as_ref());
        a.w((p & 1) << 3 | if p & 6 != 0 { 3 << 23 } else { 0 });
        a.w(if d.preambulo_corto { PREAMBULO_CORTO } else { 0 }).w(if d.ranura_corta { RANURA_CORTA } else { 0 });

        let unida = modo == Modo::Estacion && self.unida(i) && accion != AGREGAR;
        let clientes = self.estaciones.iter().any(|e| e.e.interfaz == x.i.id);
        a.w(match modo {
            Modo::Estacion if unida => filtra::GRUPO,
            Modo::Estacion => filtra::GRUPO | filtra::BALIZAS,
            Modo::PuntoAcceso if clientes => filtra::SONDAS | filtra::BALIZAS,
            Modo::PuntoAcceso => filtra::SONDAS,
            Modo::Monitor => filtra::TODO | filtra::CONTROL | filtra::GRUPO | filtra::BALIZAS | filtra::CON_FCS | filtra::SONDAS,
        });
        a.w(u32::from(d.wmm) | if canal.is_some_and(|c| c.ancho != Ancho::M20SinHt) { 2 } else { 0 });
        for (n, q) in d.edca.iter().enumerate() {
            // Lo de grupo de un punto sale con los tiempos de la voz.
            let grupo = if modo == Modo::PuntoAcceso && n == 3 { 1 << super::estaciones::FIFO_GRUPO } else { 0 };
            a.h(q.cw_min).h(q.cw_max).b(q.aifsn).b(1 << n | grupo).h(q.txop.saturating_mul(32));
        }
        a.ceros(8);

        let (intervalo, dtim) = (u32::from(d.intervalo), u32::from(d.intervalo) * u32::from(d.dtim.max(1)));
        match modo {
            Modo::Estacion => {
                let oida = l.and_then(|l| l.oida).filter(|_| unida);
                let faltan = oida.map_or(0, |o| u32::from(o.faltan).saturating_mul(intervalo).saturating_mul(1024));
                let (reloj, tsf) = oida.map_or((0, 0), |o| (o.reloj, o.tsf));
                let autorizada = self.punto_de(x.i.id).is_some_and(|k| self.estaciones[k].estado == EstadoEstacion::Autorizada);
                a.w(u32::from(unida));
                if unida {
                    a.w(reloj.wrapping_add(faltan)).d(tsf.wrapping_add(u64::from(faltan)));
                } else {
                    a.ceros(12);
                }
                a.w(intervalo).w(0).w(dtim).w(if unida && !autorizada && self.u.capa(61) { PRISA } else { 0 });
                a.w(ESCUCHA).w(u32::from(d.aid)).w(reloj);
            }
            Modo::PuntoAcceso => {
                // En los que no tienen clases de estación, la cola de grupo es del MAC.
                let cola = if self.u.api(30) { 0 } else { COLA_GRUPO as u32 };
                a.w(hora).d(0).w(intervalo).w(0).w(dtim).w(0).w(cola).w(fw);
            }
            Modo::Monitor => {}
        }
        self.orden(0, 0x28, a.hasta(LARGO_MAC))?;
        // Unirse o soltarse cambia a quién le toca aire.
        if accion == CAMBIAR { self.repartir_aire() } else { Ok(()) }
    }

    /// Cuándo sale la primera baliza: lejos de las del punto al que se esté unido.
    fn hora_de_balizas(&mut self) -> Result<u32, Fallo> {
        let ajena = self.interfaces.iter().filter(|x| x.i.modo == Modo::Estacion && x.asociada()).flat_map(|x| &x.enlaces).find_map(|l| Some((l.oida?.reloj, l.datos.intervalo)));
        if let Some((reloj, intervalo)) = ajena {
            // Entre el 36 y el 63 % del intervalo, según caiga.
            let parte = 36 + reloj % 28;
            return Ok(reloj.wrapping_add(u32::from(intervalo) * 1024 / 100 * parte));
        }
        self.t.leer_prph(RELOJ)
    }

    /// Lo del enlace va en el MAC; encenderlo es unirlo a su canal.
    pub fn mandar_enlace_viejo(&mut self, i: usize, e: usize, accion: u32, cambios: u32) -> Result<(), Fallo> {
        if accion != CAMBIAR || !self.mac_puesta(i) {
            return Ok(());
        }
        if cambios & parte::ACTIVO == 0 {
            return self.mandar_mac(i, CAMBIAR);
        }
        let l = &self.interfaces[i].enlaces[e];
        let r = l.contexto.filter(|_| l.activo).and_then(|c| self.radiado(c));
        self.unir(i, r)
    }

    // --- Uniones y reparto del aire ----------------------------------------------------------

    /// Deja un MAC unido solo a ese contexto de canal, o a ninguno.
    fn unir(&mut self, i: usize, r: Option<usize>) -> Result<(), Fallo> {
        let b = bit(self.interfaces[i].fw);
        for n in 0..self.viejo.uniones.len() {
            if self.viejo.uniones[n] & b != 0 && Some(n) != r {
                self.mandar_union(n, self.viejo.uniones[n] & !b)?;
            }
        }
        if let Some(n) = r
            && self.viejo.uniones[n] & b == 0
        {
            self.mandar_union(n, self.viejo.uniones[n] | b)?;
        }
        self.repartir_aire()
    }

    /// `BINDING`.
    fn mandar_union(&mut self, r: usize, macs: u8) -> Result<(), Fallo> {
        let antes = self.viejo.uniones[r];
        if macs & !antes == 0 {
            // Al que se va se le quita antes su aire.
            self.viejo.uniones[r] = macs;
            let hecho = self.repartir_aire();
            self.viejo.uniones[r] = antes;
            hecho?;
        }
        let accion = match (antes, macs) {
            (0, _) => AGREGAR,
            (_, 0) => QUITAR,
            _ => CAMBIAR,
        };
        let mut a = Arma::nueva();
        a.w(r as u32).w(accion);
        let mut puestos = (0..8u32).filter(|n| macs >> n & 1 == 1);
        for _ in 0..3 {
            a.w(puestos.next().unwrap_or(NINGUNO));
        }
        a.w(r as u32);
        if self.u.capa(39) {
            // Los que trabajan en dos bandas dicen con cuál radio.
            let alta = self.contextos[r].puesto.is_some_and(|c| c.banda != Banda::G2);
            a.w(u32::from(self.u.capa(40) && alta));
        }
        let estado = self.t.orden_estado(0, 0x2b, &a.0)?;
        if estado != 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("el firmware no unió el MAC a su canal ({:#x})", estado)));
        }
        self.viejo.uniones[r] = macs;
        Ok(())
    }

    /// `TIME_QUOTA`: cuánto aire le toca a cada canal. Solo cuentan los que mueven
    /// datos: una estación asociada, un punto en marcha o un monitor.
    fn repartir_aire(&mut self) -> Result<(), Fallo> {
        if self.u.capa(44) {
            return Ok(());
        }
        let cuenta = |r: usize| {
            let macs = self.viejo.uniones[r];
            self.interfaces.iter().enumerate().filter(|(i, x)| macs & bit(x.fw) != 0 && (x.i.modo != Modo::Estacion || self.unida(*i))).count() as u32
        };
        let por: Vec<(u8, u32)> = (0..self.viejo.uniones.len()).map(|r| (r as u8, cuenta(r))).filter(|c| c.1 != 0).collect();
        let total: u32 = por.iter().map(|c| c.1).sum();
        let mut cuotas: Vec<(u8, u32)> = por.iter().map(|(r, n)| (*r, CUOTA / total.max(1) * n)).collect();
        if let Some(primera) = cuotas.first_mut() {
            primera.1 += CUOTA % total.max(1);
        }
        if cuotas == self.viejo.cuotas {
            return Ok(());
        }
        let larga = self.u.api(38);
        let mut a = Arma::nueva();
        for n in 0..4 {
            let (r, c) = cuotas.get(n).map_or((NINGUNO, 0), |(r, c)| (u32::from(*r), *c));
            a.w(r).w(c).w(0);
            if larga {
                a.w(0);
            }
        }
        self.orden(0, 0x2c, &a)?;
        self.viejo.cuotas = cuotas;
        Ok(())
    }

    /// `PHY_CONTEXT`, en su primera forma.
    pub fn mandar_contexto_viejo(&mut self, r: usize, c: &Canal, accion: u32) -> Result<(), Fallo> {
        let (banda, ancho, lugar) = (banda_fw(c.banda), ancho_fw(c.ancho), lugar_del_primario(c));
        let mut a = Arma::nueva();
        a.w(r as u32).w(accion).w(0).w(0);
        if self.u.capa(48) {
            a.w(u32::from(c.numero())).b(banda).b(ancho).b(lugar).b(0);
        } else {
            a.b(banda).b(c.numero()).b(ancho).b(lugar);
        }
        a.w(u32::from(self.antenas_tx)).w(self.cadenas()).w(0).w(0);
        self.orden(0, 0x08, &a).map(drop)
    }

    // --- Tiempo reservado ------------------------------------------------------------------------

    /// `TIME_EVENT`: se queda en el canal mientras se conecta.
    pub fn reservar_viejo(&mut self, i: usize, tu: u32) -> Result<(), Fallo> {
        self.soltar_reserva_vieja(i)?;
        let fw = self.interfaces[i].fw;
        let mut a = Arma::nueva();
        // Una vez, entera, ya mismo, y que avise al empezar y al terminar.
        a.w(u32::from(fw)).w(AGREGAR).w(0).w(0).w(DEMORA).w(0).w(1).w(tu).b(1).b(0).h(1 | 2 | 1 << 11);
        let r = self.orden(0, 0x29, &a)?;
        if r.len() < 16 || en32(&r, 0) != 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("el firmware no reservó el canal ({:#x})", en32(&r, 0))));
        }
        self.viejo.reservas.push((fw, en32(&r, 8)));
        Ok(())
    }

    pub fn soltar_reserva_vieja(&mut self, i: usize) -> Result<(), Fallo> {
        let fw = self.interfaces[i].fw;
        let Some(n) = self.viejo.reservas.iter().position(|r| r.0 == fw) else { return Ok(()) };
        let (_, cual) = self.viejo.reservas.remove(n);
        self.orden(0, 0x29, Arma::nueva().w(u32::from(fw)).w(QUITAR).w(cual).hasta(36)).map(drop)
    }

    pub fn aviso_tiempo_viejo(&mut self, p: &Paq) {
        let (cual, que, bien) = (en32(&p.datos, 8), en32(&p.datos, 16), en32(&p.datos, 20) != 0);
        let Some(n) = self.viejo.reservas.iter().position(|r| r.1 == cual) else { return };
        let fw = self.viejo.reservas[n].0;
        let empieza = bien && que & 1 != 0 && que & 2 == 0;
        if !empieza {
            self.viejo.reservas.remove(n);
        }
        if let Some(i) = self.interfaces.iter().position(|x| x.fw == fw) {
            let interfaz = self.interfaces[i].i.id;
            self.reserva_cambio(i, interfaz, empieza);
        }
    }

    // --- La baliza del punto al que se está unido ----------------------------------------------------

    /// Anota cuándo llegó una baliza del punto propio. La primera tras asociarse
    /// completa el MAC, que sin ella no sabe cuándo despertar.
    pub fn oir_baliza(&mut self, t: &[u8], reloj: u32) {
        let (Some(red), Some(hora)) = (t.get(16..22), t.get(24..32)) else { return };
        let de = |x: &crate::chip::Inter| x.i.modo == Modo::Estacion && x.enlaces.first().is_some_and(|l| l.datos.bssid[..] == *red);
        let Some(i) = self.interfaces.iter().position(de) else { return };
        // El TIM: identificador 5, y su primer byte dice cuántas faltan.
        let mut n = 36;
        let faltan = loop {
            let Some([id, largo]) = t.get(n..n + 2) else { return };
            if *id == 5 {
                break t.get(n + 2).copied().unwrap_or(0);
            }
            n += 2 + usize::from(*largo);
        };
        let tsf = hora.iter().rev().fold(0u64, |v, b| v << 8 | u64::from(*b));
        let antes = self.unida(i);
        self.interfaces[i].enlaces[0].oida = Some(Oida { tsf, reloj, faltan });
        if !antes
            && self.unida(i)
            && let Err(f) = self.mandar_mac(i, CAMBIAR).and_then(|()| self.energia_mac(i))
        {
            self.diario.avisar(format!("completar la asociación con la primera baliza: {}", f));
        }
    }

    // --- El punto de acceso -----------------------------------------------------------------------------

    /// Con la plantilla de la baliza ya puesta, le da el MAC, el canal y sus
    /// estaciones internas.
    pub fn empezar_punto_viejo(&mut self, i: usize, e: usize) -> Result<(), Fallo> {
        self.viejo.puntos |= bit(self.interfaces[i].fw);
        if let Err(f) = self.mandar_mac(i, AGREGAR) {
            self.viejo.puntos &= !bit(self.interfaces[i].fw);
            return Err(f);
        }
        let l = &self.interfaces[i].enlaces[e];
        let r = l.contexto.and_then(|c| self.radiado(c)).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "el punto de acceso no tiene canal"))?;
        let potencia = l.datos.potencia;
        self.interfaces[i].enlaces[e].activo = true;
        self.unir(i, Some(r))?;
        // La plantilla ya nombró el número de la de difusión.
        let orden = if self.u.api(30) { [Clase::Grupo, Clase::Difusion] } else { [Clase::Difusion, Clase::Grupo] };
        for clase in orden {
            let mac = if clase == Clase::Grupo { MAC_GRUPO } else { MAC_DIFUSION };
            let n = self.crear_interna(i, e, clase, Some(mac))?;
            let l = &mut self.interfaces[i].enlaces[e];
            if clase == Clase::Grupo {
                l.grupo = Some(n);
            } else {
                l.difusion = Some(n);
            }
        }
        self.poner_potencia(i, e, potencia)?;
        self.poner_claves_grupo(i, e)
    }

    pub fn parar_punto_viejo(&mut self, i: usize, _e: usize) -> Result<(), Fallo> {
        if !self.mac_puesta(i) {
            return Ok(());
        }
        self.unir(i, None)?;
        self.mandar_mac(i, QUITAR)?;
        self.viejo.puntos &= !bit(self.interfaces[i].fw);
        Ok(())
    }
}
