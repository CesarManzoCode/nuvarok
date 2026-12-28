//! El envío en A-MPDU: con un acuse por bloques en marcha, las tramas de una
//! estación y un TID se retienen mientras haya un agregado suyo en el aire y
//! salen juntas cuando vuelve su estado. La MAC pone los separadores y el equipo
//! marca cuál es la primera, cuáles van en medio y cuál la última; las que el
//! mapa de acuses no traiga se repiten delante de las nuevas.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use biblioteca::tiempo::monotonico;
use controlador::Fallo;
use controlador::familias::wifi::*;

use crate::broadcom::Broadcom;
use crate::trafico::{Pendiente, como_tasa};
use crate::trama::{self, ClaveDeEnvio, Plan, Rapidez};

/// Las que van juntas como mucho.
const EN_UN_AGREGADO: usize = 16;
/// Las retenidas por sesión antes de rechazar más.
const RETENIDAS: usize = 64;
/// Veces que se repite una sin acuse.
const INTENTOS: u8 = 5;
/// La ventana que se ofrece en los dos sentidos.
pub const VENTANA: u16 = 64;
/// Microsegundos en el aire que no pasa un agregado.
const AIRE_US: u64 = 4000;

/// Una trama que espera salir o volver a salir en un agregado.
pub struct Retenida {
    pub marca: u32,
    pub interfaz: u8,
    pub cola: usize,
    /// La 802.11, con su número de secuencia y su IV puestos.
    pub datos: Vec<u8>,
    pub clave: Option<ClaveDeEnvio>,
    pub tasa: Rapidez,
    pub respaldo: Rapidez,
    pub intentos: u8,
}

impl Retenida {
    fn secuencia(&self) -> u16 {
        self.datos.get(22..24).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]) >> 4)
    }

    /// Lo que ocupa dentro del agregado: la trama, lo que agrega el cifrado, la
    /// comprobación, el relleno a cuatro bytes y el separador.
    fn en_el_agregado(&self) -> usize {
        let trama = self.datos.len() + self.clave.map_or(0, |c| c.final_) + 4;
        trama.next_multiple_of(4) + 4
    }
}

/// Las tramas de un agregado en el aire.
pub struct Agregado {
    pub estacion: u16,
    pub tid: u8,
    /// Con la cookie de cada descriptor, en orden.
    pub tramas: Vec<(u16, Retenida)>,
}

pub struct Sesion {
    pub estacion: u16,
    pub tid: u8,
    /// Lo que la estación admite en su ventana.
    ventana: u16,
    cola: VecDeque<Retenida>,
    en_vuelo: bool,
}

/// El mapa de acuses de un A-MPDU, repartido en los dos estados: los cuatro
/// primeros en el sitio de los reintentos del primero, los cuatro siguientes en
/// los bits 1 a 4 del segundo y el resto en sus bytes altos y en la palabra
/// que lo acompaña.
pub fn mapa_de_acuses(primero: u32, segundo: u32, cuarto: u32) -> u64 {
    let mut bajo = ((primero >> 12) & 0x0F) | ((segundo & 0x1E) << 3);
    bajo |= segundo & 0xFFFF_FF00;
    u64::from(bajo) | u64::from(cuarto) << 32
}

impl Broadcom {
    /// Si se ofrece 802.11n: la capa lo lleva y la cola es por DMA.
    pub fn con_ht(&self) -> bool {
        !self.usar_pio && self.radio.n
    }

    pub fn sesion_de(&self, estacion: u16, tid: u8) -> Option<usize> {
        self.sesiones.iter().position(|s| s.estacion == estacion && s.tid == tid)
    }

    /// Lo que pide el servicio sobre los acuses por bloques. El de recibir lo
    /// manda el microcódigo solo y el orden lo pone el servicio.
    pub fn acuses_por_bloques(&mut self, estacion: u16, tid: u8, accion: AccionBa) -> Result<u16, Fallo> {
        if !self.con_ht() {
            return Err(Fallo::no_soportado("acuses por bloques sin 802.11n"));
        }
        match accion {
            AccionBa::RecibirDesde { .. } | AccionBa::DejarDeRecibir | AccionBa::PrepararEnvio => {}
            AccionBa::Enviar { ventana, .. } => {
                if self.sesion_de(estacion, tid).is_none() {
                    self.sesiones.push(Sesion {
                        estacion,
                        tid,
                        ventana: ventana.clamp(1, VENTANA),
                        cola: VecDeque::new(),
                        en_vuelo: false,
                    });
                }
            }
            AccionBa::DejarDeEnviar => {
                if let Some(k) = self.sesion_de(estacion, tid) {
                    let s = self.sesiones.remove(k);
                    for r in s.cola {
                        self.abandonar(estacion, r);
                    }
                }
            }
        }
        Ok(0)
    }

    /// Lo que no va a salir: se avisa como no acusado en la próxima vuelta.
    fn abandonar(&mut self, estacion: u16, r: Retenida) {
        let tasa = como_tasa(r.tasa, false);
        self.por_entregar.enviadas.push(Enviada {
            marca: r.marca,
            estacion: Some(estacion),
            acusada: false,
            dormia: false,
            tasa: Some(tasa),
            intentos: r.intentos.max(1),
            tramas: 0,
            acusadas: 0,
        });
    }

    pub fn retener(&mut self, estacion: u16, tid: u8, r: Retenida) -> Result<(), ErrorTx> {
        let Some(k) = self.sesion_de(estacion, tid) else { return Err(ErrorTx::Desconocida) };
        let cola = r.cola;
        if self.sesiones[k].cola.len() >= RETENIDAS {
            if let Some(m) = self.marcha.as_mut() {
                m.llenas |= 1 << cola;
            }
            return Err(ErrorTx::ColaLlena);
        }
        self.sesiones[k].cola.push_back(r);
        if !self.sesiones[k].en_vuelo {
            self.soltar_agregado(k);
        }
        Ok(())
    }

    /// Saca de cada sesión sin nada en el aire lo que tenga retenido.
    pub fn soltar_retenidas(&mut self) {
        for k in 0..self.sesiones.len() {
            if !self.sesiones[k].en_vuelo && !self.sesiones[k].cola.is_empty() {
                self.soltar_agregado(k);
            }
        }
    }

    /// El largo de agregado que la estación admite, según su campo de HT.
    fn largo_admitido(&self, estacion: u16) -> usize {
        let exponente = self
            .estaciones
            .iter()
            .find(|c| c.estacion.id == estacion)
            .and_then(|c| c.estacion.enlaces.first())
            .and_then(|e| e.ht)
            .map_or(0, |ht| ht[2] & 3);
        (1usize << (13 + u32::from(exponente))) - 1
    }

    fn soltar_agregado(&mut self, k: usize) {
        let (estacion, tid) = (self.sesiones[k].estacion, self.sesiones[k].tid);
        let admitido = self.largo_admitido(estacion);
        let ventana = usize::from(self.sesiones[k].ventana).min(EN_UN_AGREGADO);
        let radio = self.radio;
        let Some(primera) = self.sesiones[k].cola.front() else { return };
        let (cola, tasa, respaldo, base) = (primera.cola, primera.tasa, primera.respaldo, primera.secuencia());
        let por_tiempo = (u64::from(tasa.kbps()) * AIRE_US / 8000) as usize;
        let tope = admitido.min(por_tiempo);
        let Some(m) = self.marcha.as_mut() else { return };
        let libres = m.transporte.huecos(cola).min(ventana);
        if libres == 0 {
            return;
        }
        let mut tramas = Vec::new();
        let mut total = 0;
        while tramas.len() < libres {
            let Some(r) = self.sesiones[k].cola.front() else { break };
            // Fuera de la ventana desde la más vieja no se puede ir.
            let fuera = (r.secuencia().wrapping_sub(base) & 0x0FFF) >= VENTANA;
            if !tramas.is_empty() && (total + r.en_el_agregado() > tope || fuera) {
                break;
            }
            total += r.en_el_agregado();
            let Some(r) = self.sesiones[k].cola.pop_front() else { break };
            tramas.push(r);
        }
        let Some(ultima) = tramas.last() else { return };
        // La última va sin relleno.
        let relleno = (ultima.datos.len() + ultima.clave.map_or(0, |c| c.final_) + 4).wrapping_neg() % 4;
        let total = total.saturating_sub(4 + relleno);
        let cuantas = tramas.len();
        let mut puestas = Vec::with_capacity(cuantas);
        for (i, r) in tramas.into_iter().enumerate() {
            let Some(cookie) = self.cookie_nueva(cola) else { break };
            let Some(m) = self.marcha.as_mut() else { break };
            let lugar = if i + 1 == cuantas {
                3
            } else if i == 0 {
                1
            } else {
                2
            };
            let mut datos = r.datos.clone();
            let plan = Plan {
                radio,
                tasa,
                respaldo,
                agregado: Some(lugar),
                total: (i == 0).then_some(total),
                preambulo_corto: false,
                rts: false,
                cts: false,
                acuse: true,
                cookie,
                canal: m.fisica.canal(),
                clave: r.clave,
            };
            let puesta = trama::cabecera(m.formato, &plan, &mut datos)
                .is_some_and(|cabecera| m.transporte.poner(cola, &cabecera, &datos, cookie));
            if !puesta {
                self.diario.anotar("una trama no entró en su agregado");
                self.abandonar(estacion, r);
                continue;
            }
            self.cuentas.tx_tramas = self.cuentas.tx_tramas.wrapping_add(1);
            self.cuentas.tx_bytes = self.cuentas.tx_bytes.wrapping_add(datos.len() as u64);
            puestas.push((cookie, r));
        }
        let Some(&(primera_cookie, _)) = puestas.first() else { return };
        let marca = puestas[0].1.marca;
        self.sesiones[k].en_vuelo = true;
        let Some(m) = self.marcha.as_mut() else { return };
        m.pendientes.push(Pendiente {
            cookie: primera_cookie,
            cola,
            marca,
            estacion: Some(estacion),
            tasa,
            respaldo,
            preambulo_corto: false,
            desde_ns: monotonico(),
            agregado: Some(Agregado { estacion, tid, tramas: puestas }),
        });
        m.transporte.avisar(&self.d, cola);
    }

    /// El estado de un agregado: `acuses` trae la primera secuencia del mapa y
    /// el mapa, si el otro contestó.
    pub fn resolver_agregado(
        &mut self,
        cola: usize,
        a: Agregado,
        tasa: Rapidez,
        acuses: Option<(u16, u64)>,
        reintenta: bool,
        n: &mut Novedades,
    ) {
        if let Some(&(ultima, _)) = a.tramas.last()
            && let Some(m) = self.marcha.as_mut()
        {
            m.transporte.terminada(cola, ultima);
        }
        let tasa = como_tasa(tasa, false);
        let mut repetir = Vec::new();
        let mut perdida: Option<Retenida> = None;
        for (_, mut r) in a.tramas {
            let acusada = acuses.is_some_and(|(desde, mapa)| {
                let k = r.secuencia().wrapping_sub(desde) & 0x0FFF;
                k < 64 && mapa & (1 << k) != 0
            });
            r.intentos = r.intentos.saturating_add(1);
            if !acusada && reintenta && r.intentos < INTENTOS {
                repetir.push(r);
                continue;
            }
            self.anotar_enviada(Some(a.estacion), tasa, acusada, r.intentos);
            n.enviadas.push(Enviada {
                marca: r.marca,
                estacion: Some(a.estacion),
                acusada,
                dormia: false,
                tasa: Some(tasa),
                intentos: r.intentos,
                tramas: 0,
                acusadas: 0,
            });
            if !acusada {
                perdida = Some(r);
            }
        }
        let Some(k) = self.sesion_de(a.estacion, a.tid) else {
            // La sesión se cerró con el agregado en el aire.
            for r in repetir {
                self.abandonar(a.estacion, r);
            }
            return;
        };
        for r in repetir.into_iter().rev() {
            self.sesiones[k].cola.push_front(r);
        }
        self.sesiones[k].en_vuelo = false;
        // Con una abandonada la ventana del otro quedaría esperándola: se le
        // dice desde dónde seguir.
        if let Some(r) = perdida {
            let desde = self.sesiones[k].cola.front().map_or_else(|| r.secuencia().wrapping_add(1) & 0x0FFF, Retenida::secuencia);
            self.pedir_que_avance(&r, a.tid, desde);
        }
    }

    /// Manda un `BlockAckReq` comprimido.
    fn pedir_que_avance(&mut self, r: &Retenida, tid: u8, desde: u16) {
        let Some(direcciones) = r.datos.get(4..16) else { return };
        let mut t = Vec::from([0x84u8, 0, 0, 0]);
        t.extend_from_slice(direcciones);
        t.extend_from_slice(&(0x0004u16 | u16::from(tid) << 12).to_le_bytes());
        t.extend_from_slice(&(desde << 4).to_le_bytes());
        let mut e = Envio::nuevo(&t, Formato::Dot11, r.interfaz);
        let tasas = [Intento { tasa: Tasa::Legado { x100k: 60, preambulo_corto: false }, veces: 1, rts: false, cts: false }];
        e.tasas = &tasas;
        e.acceso = Acceso::Voz;
        if let Err(f) = self.enviar_trama(&e) {
            self.diario.anotar(alloc::format!("no salió el BlockAckReq: {f:?}"));
        }
    }

    /// Al apagar o vaciar: las retenidas no van a salir.
    pub fn abandonar_retenidas(&mut self) {
        let sesiones = core::mem::take(&mut self.sesiones);
        for mut s in sesiones {
            let estacion = s.estacion;
            for r in core::mem::take(&mut s.cola) {
                self.abandonar(estacion, r);
            }
            self.sesiones.push(s);
        }
    }
}
