//! El cliente DHCPv6 (RFC 8415) de cada interfaz: se pone en marcha cuando el
//! router anuncia «configuración administrada» (M, direcciones y más) u «otra
//! configuración» (O, solo servidores DNS), cuando el usuario lo fuerza o cuando
//! pide un prefijo delegado, y escribe sus resultados en el estado de IPv6 de la
//! interfaz: direcciones (origen `DHCP6`, que pasan por la prueba de duplicado
//! como cualquiera), prefijos delegados, servidores DNS y lista de búsqueda de
//! dominios. Son funciones de `Servicio`.
//!
//! # Lo que hace
//! - **Con direcciones (M)**: `SOLICIT` → `ADVERTISE` → `REQUEST` → `REPLY`. Se
//!   junta el primer `ADVERTISE` y el de mayor preferencia hasta que vence la
//!   primera espera (o al instante con preferencia 255). Una asociación de
//!   identidad `IA_NA`, con el DUID de capa de enlace (`DUID-LL`) y el IAID sacado
//!   de la MAC. Pide servidores DNS (opción 23) y dominios de búsqueda (24).
//! - **Confirmación rápida** (Rapid Commit, RFC 8415 5.1 y 18.2.1): el `SOLICIT`
//!   la ofrece (se puede apagar con `CONFIG6`); si un servidor contesta con un
//!   `REPLY` que la lleva, ese `REPLY` es el arrendamiento y se ahorran dos
//!   mensajes. Un `ADVERTISE` normal sigue el camino de siempre.
//! - **Delegación de prefijos** (IA_PD, RFC 8415 6.3): si se pide
//!   (`CONFIG6`), el `SOLICIT` y el `REQUEST` llevan además una asociación de
//!   prefijos; los prefijos que da el servidor se guardan con sus vidas, se
//!   renuevan con las mismas T1 y T2, se sueltan con `RELEASE` y se listan con
//!   `PREFIJOS6`. Esta pieza no los reparte a otras redes (no es router): quien
//!   configure las interfaces de abajo los toma de la lista.
//! - **Vida del arrendamiento**: renueva con `RENEW` a T1, cambia a `REBIND` a
//!   T2 y, si la vida válida se acaba, descarta las direcciones y vuelve a
//!   `SOLICIT`. Sin T1 ni T2 usa la mitad y 4/5 de la vida preferida más corta.
//! - **Sin direcciones (O)**: `INFORMATION-REQUEST` y repetición según el tiempo
//!   de refresco que dé el servidor (por omisión un día, mínimo 10 minutos).
//! - **Reanudar**: con la red intacta se manda `CONFIRM`; si la contesta
//!   «no está en el enlace» se empieza de nuevo.
//! - **Reintentos**: los tiempos de RFC 8415 15, con su desfase aleatorio y su
//!   tope, y los plazos propios de cada mensaje (`REQUEST` 10 intentos,
//!   `CONFIRM` 10 s, `RELEASE` 4 intentos de 1, 2, 4 y 8 s).
//! - **Salir**: `RELEASE` con sus reintentos al quitar la configuración (las
//!   direcciones salen de la interfaz al instante; el `RELEASE` sigue aparte hasta que el
//!   servidor confirma o se acaban los intentos, escuchando en la dirección que usó,
//!   mientras el cliente ya puede pedir otro arrendamiento) y `DECLINE` si una dirección salió repetida.
//!
//! # Lo que no hace
//! No usa las direcciones temporales de DHCPv6 (IA_TA), ni la opción de servidor
//! unicast, ni `RECONFIGURE`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::tiempo::monotonico;

use red::protocolo::{estado_direccion6, origen_direccion6};
use red::trama::Ip6;
use red::trama6::{
    DHCP6_SERVIDORES, Ipv6, construir_ipv6, construir_udp6, dhcp6, es_enlace_local, mac_de_grupo, proto6, texto_ip6,
};
use red::trama::Udp;

use crate::pila6::{quedan_s, vence_en};
use crate::servicio::{SEGUNDO, Servicio};

/// En qué punto del intercambio va el cliente.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fase {
    Inactivo,
    /// Mandó `SOLICIT`.
    Solicitando,
    /// Mandó `REQUEST`.
    Pidiendo,
    /// Con direcciones vigentes, esperando T1.
    Asignado,
    Renovando,
    Reenlazando,
    Confirmando,
    /// Mandó `INFORMATION-REQUEST`.
    Informando,
    /// Tiene la información (sin direcciones) y espera para refrescarla.
    Informado,
    /// Espera unos segundos antes de empezar de nuevo (tras un `DECLINE` o un fallo).
    Espera,
}

impl Fase {
    fn nombre(self) -> &'static str {
        match self {
            Fase::Inactivo => "inactivo",
            Fase::Solicitando => "SOLICIT enviado",
            Fase::Pidiendo => "REQUEST enviado",
            Fase::Asignado => "asignado",
            Fase::Renovando => "renovando (RENEW)",
            Fase::Reenlazando => "reenlazando (REBIND)",
            Fase::Confirmando => "confirmando (CONFIRM)",
            Fase::Informando => "INFORMATION-REQUEST enviado",
            Fase::Informado => "información recibida",
            Fase::Espera => "en espera",
        }
    }
}

/// El estado del cliente DHCPv6 de una interfaz.
pub struct Dhcp6Estado {
    pub fase: Fase,
    pub xid: u32,
    /// Intentos del mensaje actual y el tiempo de retransmisión vigente (ns).
    pub intentos: u32,
    pub rt: i64,
    /// Cuándo hay que hacer algo (0 = nunca).
    pub proximo: i64,
    /// Cuándo empezó el intercambio actual (para el tiempo transcurrido) y su plazo máximo (0 = sin).
    pub inicio: i64,
    pub limite: i64,
    pub servidor_id: Vec<u8>,
    /// La mejor oferta recibida en `Solicitando`.
    pub oferta: Option<dhcp6::Mensaje>,
    pub t1: i64,
    pub t2: i64,
    pub valida_hasta: i64,
    pub direcciones: Vec<Ip6>,
    pub dns: Vec<Ip6>,
    pub dns_hasta: i64,
    /// Lista de búsqueda de dominios que dio el servidor (vale mientras valga `dns_hasta`).
    pub dominios: Vec<String>,
    /// La sesión actual pide direcciones (IA_NA) y/o prefijos (IA_PD).
    pub con_na: bool,
    pub con_pd: bool,
    /// El `SOLICIT` ofreció la confirmación rápida.
    pub rapid: bool,
    pub prefijos: Vec<PrefijoDelegado>,
    pub contador_tramas: u32,
    pub ultimo_estado: Option<(u16, String)>,
}

/// Un prefijo que dio el servidor, con los instantes en que deja de ser preferido y de valer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrefijoDelegado {
    pub prefijo: Ip6,
    pub largo: u8,
    pub preferido_hasta: i64,
    pub valido_hasta: i64,
}

impl Dhcp6Estado {
    pub fn nuevo() -> Dhcp6Estado {
        Dhcp6Estado {
            fase: Fase::Inactivo,
            xid: 0,
            intentos: 0,
            rt: 0,
            proximo: 0,
            inicio: 0,
            limite: 0,
            servidor_id: Vec::new(),
            oferta: None,
            t1: 0,
            t2: 0,
            valida_hasta: 0,
            direcciones: Vec::new(),
            dns: Vec::new(),
            dns_hasta: 0,
            dominios: Vec::new(),
            con_na: false,
            con_pd: false,
            rapid: false,
            prefijos: Vec::new(),
            contador_tramas: 0,
            ultimo_estado: None,
        }
    }

    /// Un cliente nuevo que conserva lo que ya sabía de DNS y dominios (para empezar de nuevo sin perderlos).
    pub fn nuevo_con_info(&mut self) -> Dhcp6Estado {
        Dhcp6Estado {
            dns: core::mem::take(&mut self.dns),
            dns_hasta: self.dns_hasta,
            dominios: core::mem::take(&mut self.dominios),
            ..Dhcp6Estado::nuevo()
        }
    }

    /// `true` mientras el cliente está en marcha (acepta mensajes en el puerto 546).
    pub fn activo(&self) -> bool {
        self.fase != Fase::Inactivo
    }

    /// `true` si tiene direcciones con arrendamiento vigente.
    pub fn tiene_arrendamiento(&self) -> bool {
        matches!(self.fase, Fase::Asignado | Fase::Renovando | Fase::Reenlazando) && (!self.direcciones.is_empty() || !self.prefijos.is_empty())
    }

    pub fn proximo_plazo(&self) -> Option<i64> {
        (self.proximo != 0).then_some(self.proximo)
    }
}

/// Un `RELEASE` en curso: el arrendamiento que se suelta, aparte del cliente, que ya puede volver
/// a pedir otro. Se reintenta hasta que el servidor contesta o se acaban los intentos.
pub struct Liberacion {
    pub xid: u32,
    pub servidor_id: Vec<u8>,
    pub direcciones: Vec<Ip6>,
    pub prefijos: Vec<PrefijoDelegado>,
    /// La dirección de enlace local desde la que se pidió (puede haberse ido ya de la interfaz).
    pub origen: Ip6,
    pub intentos: u32,
    pub rt: i64,
    pub proximo: i64,
    pub inicio: i64,
}

/// Cuántos `RELEASE` en curso se guardan como mucho por interfaz.
const MAX_LIBERACIONES: usize = 4;

/// El DUID de capa de enlace más hora no se usa: `DUID-LL` (RFC 8415 11.4) con tipo de hardware 1.
fn duid_ll(mac: &[u8; 6]) -> Vec<u8> {
    let mut d = Vec::with_capacity(10);
    d.extend_from_slice(&3u16.to_be_bytes());
    d.extend_from_slice(&1u16.to_be_bytes());
    d.extend_from_slice(mac);
    d
}

/// Los tiempos de cada mensaje (RFC 8415 7.6): espera inicial, espera máxima y cuántos intentos.
struct Tiempos {
    irt: i64,
    mrt: i64,
    mrc: u32,
}

const T_SOLICIT: Tiempos = Tiempos { irt: SEGUNDO, mrt: 3600 * SEGUNDO, mrc: 0 };
const T_REQUEST: Tiempos = Tiempos { irt: SEGUNDO, mrt: 30 * SEGUNDO, mrc: 10 };
const T_CONFIRM: Tiempos = Tiempos { irt: SEGUNDO, mrt: 4 * SEGUNDO, mrc: 0 };
const T_RENEW: Tiempos = Tiempos { irt: 10 * SEGUNDO, mrt: 600 * SEGUNDO, mrc: 0 };
const T_INFO: Tiempos = Tiempos { irt: SEGUNDO, mrt: 3600 * SEGUNDO, mrc: 0 };
/// `REL_TIMEOUT` y `REL_MAX_RC` (RFC 8415 7.6): 4 intentos, el primero a 1 s, sin tope de espera.
const T_RELEASE: Tiempos = Tiempos { irt: SEGUNDO, mrt: 0, mrc: 4 };
/// Cuánto dura la confirmación antes de seguir con lo que había (RFC 8415 18.2.3: 10 s).
const DURACION_CONFIRMACION: i64 = 10 * SEGUNDO;
/// Cuánto se espera antes de volver a empezar tras un fallo.
const ESPERA_REINICIO: i64 = 10 * SEGUNDO;
/// Refresco de la información sin direcciones por omisión y su mínimo (RFC 8415 21.23, 7.6).
const REFRESCO_OMISION_S: u32 = 86_400;
const REFRESCO_MINIMO_S: u32 = 600;

impl Servicio {
    /// `rand` por mil entre -100 y +100.
    fn rand_milesimas(&mut self) -> i64 {
        (self.tcp.azar.u32() % 201) as i64 - 100
    }

    /// El tiempo de retransmisión que sigue (RFC 8415 15): el primero ronda `irt`
    /// (con el desfase positivo en `SOLICIT`); los demás duplican el anterior, con tope.
    fn siguiente_rt(&mut self, anterior: i64, t: &Tiempos, primero: bool, solo_positivo: bool) -> i64 {
        let mut r = self.rand_milesimas();
        if primero && solo_positivo {
            r = r.abs();
        }
        let rt = if primero { t.irt + t.irt / 1000 * r } else { 2 * anterior + anterior / 1000 * r };
        if t.mrt > 0 && rt > t.mrt {
            let r = self.rand_milesimas();
            return t.mrt + t.mrt / 1000 * r;
        }
        rt
    }

    /// Se quita todo lo que DHCPv6 puso (sin avisar al servidor) y el cliente queda inactivo.
    pub fn dhcp6_reiniciar(&mut self, idx: usize) {
        let d = &mut self.interfaces[idx].v6.dhcp;
        *d = Dhcp6Estado::nuevo();
        let mut k = 0;
        while k < self.interfaces[idx].v6.dirs.len() {
            if self.interfaces[idx].v6.dirs[k].origen == origen_direccion6::DHCP6 {
                self.quitar_dir6(idx, k);
            } else {
                k += 1;
            }
        }
    }

    /// ¿Hay que correr DHCPv6? Con M, direcciones; con O, solo información; forzado, direcciones.
    pub fn dhcp6_evaluar(&mut self, idx: usize) {
        if !self.usable6(idx) || self.interfaces[idx].v6.enlace_local().is_none() {
            return;
        }
        let (m, o, forzar, pd, fase) = {
            let v = &self.interfaces[idx].v6;
            (v.administrada, v.otra, v.forzar_dhcp6, v.pedir_prefijo, v.dhcp.fase)
        };
        let con_direcciones = m || forzar;
        // Un prefijo delegado se pide aunque el router no anuncie M.
        let con_asociaciones = con_direcciones || pd;
        match fase {
            Fase::Inactivo if con_asociaciones => self.dhcp6_empezar(idx, con_direcciones, pd, true),
            Fase::Inactivo if o => self.dhcp6_empezar(idx, false, false, false),
            // Estaba pidiendo solo información y ahora el router pide direcciones.
            Fase::Informando | Fase::Informado if con_asociaciones => self.dhcp6_empezar(idx, con_direcciones, pd, true),
            _ => {}
        }
    }

    fn dhcp6_empezar(&mut self, idx: usize, con_na: bool, con_pd: bool, con_asociaciones: bool) {
        let ahora = monotonico();
        let xid = self.tcp.azar.u32() & 0x00ff_ffff;
        // Un retardo aleatorio hasta 1 s antes del primer mensaje (RFC 8415 18.2.1).
        let retardo = (self.tcp.azar.u32() % 1000) as i64 * 1_000_000;
        let rapid = con_asociaciones && self.interfaces[idx].v6.rapid_commit;
        let d = &mut self.interfaces[idx].v6.dhcp;
        *d = d.nuevo_con_info();
        d.con_na = con_na;
        d.con_pd = con_pd;
        d.rapid = rapid;
        d.xid = xid;
        d.fase = if con_asociaciones { Fase::Solicitando } else { Fase::Informando };
        d.inicio = ahora + retardo;
        d.proximo = ahora + retardo;
        d.intentos = 0;
        let texto = match (con_na, con_pd) {
            (true, true) => "SOLICIT de direcciones y de prefijo delegado",
            (false, true) => "SOLICIT de prefijo delegado",
            (true, false) => "SOLICIT (el router anuncia configuración administrada, o se forzó)",
            (false, false) => "INFORMATION-REQUEST (el router anuncia otra configuración)",
        };
        self.interfaces[idx].anotar(format!("DHCPv6: se empieza con {}{}", texto, if rapid { ", ofreciendo confirmación rápida" } else { "" }));
    }

    /// Tras reanudar: confirmar que las direcciones siguen valiendo en este enlace.
    pub fn dhcp6_confirmar(&mut self, idx: usize) {
        let ahora = monotonico();
        let d = &self.interfaces[idx].v6.dhcp;
        if !matches!(d.fase, Fase::Asignado | Fase::Renovando | Fase::Reenlazando) || d.direcciones.is_empty() {
            self.dhcp6_evaluar(idx);
            return;
        }
        let xid = self.tcp.azar.u32() & 0x00ff_ffff;
        let retardo = (self.tcp.azar.u32() % 1000) as i64 * 1_000_000;
        let d = &mut self.interfaces[idx].v6.dhcp;
        d.fase = Fase::Confirmando;
        d.xid = xid;
        d.intentos = 0;
        d.inicio = ahora + retardo;
        d.limite = ahora + retardo + DURACION_CONFIRMACION;
        d.proximo = ahora + retardo;
        self.interfaces[idx].anotar(String::from("DHCPv6: se confirman las direcciones tras reanudar (CONFIRM)"));
    }

    /// `RELEASE` de lo que se tiene (direcciones y prefijos), con los reintentos de RFC 8415 18.2.7 (4
    /// intentos, el primero a 1 s). Las direcciones salen de la interfaz al instante y el cliente
    /// queda libre para pedir otro arrendamiento; el `RELEASE` sigue por su cuenta, escuchando el
    /// `REPLY` en la dirección que se usó, hasta que el servidor contesta o se acaban los intentos.
    pub fn dhcp6_liberar(&mut self, idx: usize) {
        let origen = self.interfaces[idx].v6.enlace_local();
        let (tiene, servidor_id, direcciones, prefijos) = {
            let d = &self.interfaces[idx].v6.dhcp;
            (d.tiene_arrendamiento(), d.servidor_id.clone(), d.direcciones.clone(), d.prefijos.clone())
        };
        let origen = match origen {
            Some(o) if tiene && !servidor_id.is_empty() && self.usable6(idx) => o,
            _ => {
                self.dhcp6_reiniciar(idx);
                return;
            }
        };
        let ahora = monotonico();
        let xid = self.tcp.azar.u32() & 0x00ff_ffff;
        let v = &mut self.interfaces[idx].v6;
        if v.liberaciones.len() >= MAX_LIBERACIONES {
            v.liberaciones.remove(0);
        }
        v.liberaciones.push(Liberacion { xid, servidor_id, direcciones, prefijos, origen, intentos: 0, rt: 0, proximo: ahora, inicio: ahora });
        self.dhcp6_reiniciar(idx);
        self.interfaces[idx].anotar(String::from("DHCPv6: RELEASE de las direcciones y prefijos (con reintentos)"));
        self.dhcp6_liberaciones(idx, ahora);
    }

    /// Manda o reintenta los `RELEASE` que vencieron y da por soltados los que ya no tienen intentos.
    fn dhcp6_liberaciones(&mut self, idx: usize, ahora: i64) {
        let mut k = 0;
        while k < self.interfaces[idx].v6.liberaciones.len() {
            let (proximo, intentos) = {
                let l = &self.interfaces[idx].v6.liberaciones[k];
                (l.proximo, l.intentos)
            };
            if ahora < proximo {
                k += 1;
                continue;
            }
            if intentos >= T_RELEASE.mrc {
                self.interfaces[idx].v6.liberaciones.remove(k);
                self.interfaces[idx].anotar(format!("DHCPv6: el servidor no contestó a los {} intentos de RELEASE; se da por soltado", T_RELEASE.mrc));
                continue;
            }
            if !self.interfaces[idx].enlace.arriba {
                // Sin enlace no hay con qué mandar: se abandona (el servidor lo olvidará al vencer).
                self.interfaces[idx].v6.liberaciones.remove(k);
                continue;
            }
            let anterior = self.interfaces[idx].v6.liberaciones[k].rt;
            let rt = self.siguiente_rt(anterior, &T_RELEASE, intentos == 0, false);
            let m = {
                let l = &self.interfaces[idx].v6.liberaciones[k];
                let iaid = self.dhcp6_iaid(idx);
                let transcurrido = (((ahora - l.inicio).max(0) / (SEGUNDO / 100)).min(0xffff)) as u16;
                let mut m = dhcp6::Mensaje {
                    tipo: dhcp6::tipo::RELEASE,
                    xid: l.xid,
                    cliente_id: duid_ll(&self.interfaces[idx].mac),
                    servidor_id: l.servidor_id.clone(),
                    transcurrido: if l.intentos == 0 { 0 } else { transcurrido },
                    ..dhcp6::Mensaje::default()
                };
                if !l.direcciones.is_empty() {
                    let direcciones = l.direcciones.iter().map(|a| dhcp6::IaDir { dir: *a, preferida_s: 0, valida_s: 0 }).collect();
                    m.ia_na.push(dhcp6::IaNa { iaid, direcciones, ..dhcp6::IaNa::default() });
                }
                if !l.prefijos.is_empty() {
                    let prefijos = l.prefijos.iter().map(|p| dhcp6::IaPrefijo { prefijo: p.prefijo, largo: p.largo, preferida_s: 0, valida_s: 0 }).collect();
                    m.ia_pd.push(dhcp6::IaPd { iaid, prefijos, ..dhcp6::IaPd::default() });
                }
                m
            };
            let origen = self.interfaces[idx].v6.liberaciones[k].origen;
            self.dhcp6_enviar_desde(idx, origen, &m);
            let l = &mut self.interfaces[idx].v6.liberaciones[k];
            l.intentos += 1;
            l.rt = rt;
            l.proximo = ahora + rt;
            k += 1;
        }
    }

    /// `DECLINE` de una dirección repetida.
    pub fn dhcp6_declinar(&mut self, idx: usize, dir: Ip6) {
        if self.usable6(idx) && !self.interfaces[idx].v6.dhcp.servidor_id.is_empty() {
            let mut m = self.dhcp6_mensaje(idx, dhcp6::tipo::DECLINE, false);
            m.ia_na = alloc::vec![dhcp6::IaNa {
                iaid: self.dhcp6_iaid(idx),
                t1: 0,
                t2: 0,
                direcciones: alloc::vec![dhcp6::IaDir { dir, preferida_s: 0, valida_s: 0 }],
                estado: None,
            }];
            self.dhcp6_enviar(idx, &m);
        }
        let ahora = monotonico();
        let d = &mut self.interfaces[idx].v6.dhcp;
        d.direcciones.retain(|x| *x != dir);
        d.fase = Fase::Espera;
        d.proximo = ahora + ESPERA_REINICIO;
    }

    fn dhcp6_iaid(&self, idx: usize) -> u32 {
        let m = self.interfaces[idx].mac;
        u32::from_be_bytes([m[2], m[3], m[4], m[5]])
    }

    /// Un mensaje del cliente con lo que todos llevan: DUID del cliente, tiempo transcurrido y,
    /// según el tipo, el DUID del servidor, la asociación de identidad y la petición de DNS.
    fn dhcp6_mensaje(&mut self, idx: usize, tipo: u8, con_servidor: bool) -> dhcp6::Mensaje {
        let ahora = monotonico();
        let mac = self.interfaces[idx].mac;
        let iaid = self.dhcp6_iaid(idx);
        let d = &self.interfaces[idx].v6.dhcp;
        let transcurrido = (((ahora - d.inicio).max(0) / (SEGUNDO / 100)).min(0xffff)) as u16;
        let mut m = dhcp6::Mensaje {
            tipo,
            xid: d.xid,
            cliente_id: duid_ll(&mac),
            pide_dns: true,
            transcurrido: if d.intentos == 0 { 0 } else { transcurrido },
            ..dhcp6::Mensaje::default()
        };
        if con_servidor {
            m.servidor_id = d.servidor_id.clone();
        }
        let direcciones: Vec<dhcp6::IaDir> = d
            .direcciones
            .iter()
            .map(|a| dhcp6::IaDir { dir: *a, preferida_s: 0, valida_s: 0 })
            .collect();
        let prefijos: Vec<dhcp6::IaPrefijo> = d
            .prefijos
            .iter()
            .map(|p| dhcp6::IaPrefijo { prefijo: p.prefijo, largo: p.largo, preferida_s: 0, valida_s: 0 })
            .collect();
        let (con_na, con_pd) = (d.con_na, d.con_pd);
        match tipo {
            dhcp6::tipo::SOLICIT | dhcp6::tipo::REQUEST => {
                if tipo == dhcp6::tipo::REQUEST {
                    if let Some(o) = &d.oferta {
                        m.servidor_id = o.servidor_id.clone();
                    }
                }
                if con_na {
                    m.ia_na.push(dhcp6::IaNa { iaid, ..dhcp6::IaNa::default() });
                }
                if con_pd {
                    m.ia_pd.push(dhcp6::IaPd { iaid, ..dhcp6::IaPd::default() });
                }
                // Solo el `SOLICIT` ofrece la confirmación rápida.
                m.rapid_commit = tipo == dhcp6::tipo::SOLICIT && d.rapid;
            }
            // CONFIRM solo habla de direcciones (RFC 8415 18.2.3).
            dhcp6::tipo::CONFIRM => {
                m.ia_na.push(dhcp6::IaNa { iaid, direcciones, ..dhcp6::IaNa::default() });
            }
            dhcp6::tipo::RENEW | dhcp6::tipo::REBIND | dhcp6::tipo::RELEASE => {
                if !direcciones.is_empty() {
                    m.ia_na.push(dhcp6::IaNa { iaid, direcciones, ..dhcp6::IaNa::default() });
                }
                if !prefijos.is_empty() {
                    m.ia_pd.push(dhcp6::IaPd { iaid, prefijos, ..dhcp6::IaPd::default() });
                }
            }
            _ => {}
        }
        if tipo == dhcp6::tipo::RELEASE || tipo == dhcp6::tipo::DECLINE || tipo == dhcp6::tipo::CONFIRM {
            m.pide_dns = false;
        }
        m
    }

    /// Manda un mensaje por multidifusión desde la dirección de enlace local.
    fn dhcp6_enviar(&mut self, idx: usize, m: &dhcp6::Mensaje) {
        let Some(origen) = self.interfaces[idx].v6.enlace_local() else { return };
        self.dhcp6_enviar_desde(idx, origen, m);
    }

    /// Manda un mensaje por multidifusión desde la dirección dada.
    fn dhcp6_enviar_desde(&mut self, idx: usize, origen: Ip6, m: &dhcp6::Mensaje) {
        let udp = construir_udp6(&origen, &DHCP6_SERVIDORES, dhcp6::PUERTO_CLIENTE, dhcp6::PUERTO_SERVIDOR, &dhcp6::construir(m));
        let paquete = construir_ipv6(&origen, &DHCP6_SERVIDORES, proto6::UDP, 64, 0, 0, &udp);
        self.interfaces[idx].v6.dhcp.contador_tramas += 1;
        let _ = self.enviar_directo6(idx, &mac_de_grupo(&DHCP6_SERVIDORES), &paquete);
    }

    /// Llegó un mensaje al puerto 546.
    pub fn dhcp6_recibido(&mut self, idx: usize, ip: &Ipv6<'_>, u: &Udp<'_>) {
        if !es_enlace_local(&ip.origen) && ip.origen == [0; 16] {
            return;
        }
        let Ok(m) = dhcp6::leer(u.carga) else {
            self.interfaces[idx].est.descartadas += 1;
            return;
        };
        let mac = self.interfaces[idx].mac;
        // El `REPLY` de un `RELEASE`: se deja de reintentar.
        if m.tipo == dhcp6::tipo::REPLY && m.cliente_id == duid_ll(&mac) {
            if let Some(k) = self.interfaces[idx].v6.liberaciones.iter().position(|l| l.xid == m.xid && l.servidor_id == m.servidor_id) {
                self.interfaces[idx].v6.liberaciones.remove(k);
                self.interfaces[idx].anotar(String::from("DHCPv6: el servidor confirmó el RELEASE"));
                return;
            }
        }
        let (fase, xid) = {
            let d = &self.interfaces[idx].v6.dhcp;
            (d.fase, d.xid)
        };
        // Debe ser nuestra transacción y llevar nuestro DUID y el del servidor.
        if m.xid != xid || m.cliente_id != duid_ll(&mac) || m.servidor_id.is_empty() {
            return;
        }
        let ahora = monotonico();
        match (fase, m.tipo) {
            // Con confirmación rápida el servidor contesta al `SOLICIT` con el `REPLY` definitivo.
            (Fase::Solicitando, dhcp6::tipo::REPLY) if m.rapid_commit && self.interfaces[idx].v6.dhcp.rapid => {
                let d = &mut self.interfaces[idx].v6.dhcp;
                d.servidor_id = m.servidor_id.clone();
                d.oferta = None;
                self.interfaces[idx].anotar(String::from("DHCPv6: el servidor aceptó la confirmación rápida (REPLY al SOLICIT)"));
                self.dhcp6_respuesta(idx, m, Fase::Pidiendo, ahora);
            }
            (Fase::Solicitando, dhcp6::tipo::ADVERTISE) => {
                if m.ia_na.iter().all(|ia| ia.direcciones.is_empty()) && m.ia_pd.iter().all(|ia| ia.prefijos.is_empty()) {
                    return;
                }
                if let Some((c, t)) = &m.estado {
                    if *c != dhcp6::estado::EXITO {
                        self.interfaces[idx].anotar(format!("DHCPv6: oferta rechazada por estado {} {}", c, t));
                        return;
                    }
                }
                let mejor = {
                    let d = &self.interfaces[idx].v6.dhcp;
                    d.oferta.as_ref().is_none_or(|o| m.preferencia.unwrap_or(0) > o.preferencia.unwrap_or(0))
                };
                if mejor {
                    let pref = m.preferencia.unwrap_or(0);
                    self.interfaces[idx].v6.dhcp.oferta = Some(m);
                    if pref == 255 {
                        self.dhcp6_pedir(idx, ahora);
                    }
                }
            }
            (Fase::Pidiendo | Fase::Renovando | Fase::Reenlazando | Fase::Confirmando, dhcp6::tipo::REPLY) => {
                self.dhcp6_respuesta(idx, m, fase, ahora);
            }
            (Fase::Informando, dhcp6::tipo::REPLY) => {
                let hasta = m.refresco.unwrap_or(REFRESCO_OMISION_S).max(REFRESCO_MINIMO_S);
                let d = &mut self.interfaces[idx].v6.dhcp;
                d.dns = m.dns.clone();
                d.dominios = m.dominios.clone();
                d.dns_hasta = vence_en(ahora, hasta);
                d.fase = Fase::Informado;
                d.proximo = vence_en(ahora, hasta);
                let n = m.dns.len();
                self.interfaces[idx].anotar(format!("DHCPv6: información recibida ({} servidores DNS), se refresca en {} s", n, hasta));
            }
            _ => {}
        }
    }

    /// Pasa a `REQUEST` con la mejor oferta.
    fn dhcp6_pedir(&mut self, idx: usize, ahora: i64) {
        let xid = self.tcp.azar.u32() & 0x00ff_ffff;
        let servidor = {
            let d = &mut self.interfaces[idx].v6.dhcp;
            let s = d.oferta.as_ref().map(|o| o.servidor_id.clone()).unwrap_or_default();
            d.servidor_id = s.clone();
            d.fase = Fase::Pidiendo;
            d.xid = xid;
            d.intentos = 0;
            d.rt = 0;
            d.inicio = ahora;
            d.proximo = ahora;
            s
        };
        let _ = servidor;
        self.interfaces[idx].anotar(String::from("DHCPv6: se elige la mejor oferta y se manda REQUEST"));
    }

    /// Un `REPLY` a `REQUEST`, `RENEW`, `REBIND` o `CONFIRM`.
    fn dhcp6_respuesta(&mut self, idx: usize, m: dhcp6::Mensaje, fase: Fase, ahora: i64) {
        if fase != Fase::Reenlazando && fase != Fase::Confirmando {
            let esperado = &self.interfaces[idx].v6.dhcp.servidor_id;
            if !esperado.is_empty() && *esperado != m.servidor_id {
                return;
            }
        }
        let estado = m.estado.clone();
        if let Some((c, t)) = &estado {
            if *c != dhcp6::estado::EXITO {
                self.interfaces[idx].anotar(format!("DHCPv6: el servidor contestó con estado {} {}", c, t));
                self.interfaces[idx].v6.dhcp.ultimo_estado = estado.clone();
                if fase == Fase::Confirmando {
                    if *c == dhcp6::estado::NO_EN_ENLACE {
                        self.dhcp6_reiniciar(idx);
                        self.dhcp6_evaluar(idx);
                    }
                    return;
                }
                // Sin asociación o sin direcciones: se empieza de nuevo tras una espera.
                self.dhcp6_reiniciar(idx);
                let d = &mut self.interfaces[idx].v6.dhcp;
                d.fase = Fase::Espera;
                d.proximo = ahora + ESPERA_REINICIO;
                return;
            }
        }
        if fase == Fase::Confirmando {
            // Siguen valiendo: se sigue con el arrendamiento.
            let d = &mut self.interfaces[idx].v6.dhcp;
            d.fase = Fase::Asignado;
            d.proximo = d.t1.max(ahora + SEGUNDO);
            self.interfaces[idx].anotar(String::from("DHCPv6: las direcciones siguen valiendo en este enlace"));
            return;
        }
        let (con_na, con_pd) = {
            let d = &self.interfaces[idx].v6.dhcp;
            (d.con_na, d.con_pd)
        };
        // Cada asociación trae su propio estado: una puede fallar y la otra servir.
        let ia_na = m.ia_na.first().filter(|ia| con_na && ia.estado.as_ref().is_none_or(|(c, _)| *c == dhcp6::estado::EXITO));
        let ia_pd = m.ia_pd.first().filter(|ia| con_pd && ia.estado.as_ref().is_none_or(|(c, _)| *c == dhcp6::estado::EXITO));
        let utiles: Vec<dhcp6::IaDir> = ia_na
            .map(|ia| ia.direcciones.iter().copied().filter(|a| a.valida_s > 0 && a.preferida_s <= a.valida_s).collect())
            .unwrap_or_default();
        let utiles_pd: Vec<dhcp6::IaPrefijo> = ia_pd
            .map(|ia| {
                ia.prefijos
                    .iter()
                    .copied()
                    .filter(|p| p.valida_s > 0 && p.preferida_s <= p.valida_s && p.largo >= 1 && p.largo <= 64)
                    .collect()
            })
            .unwrap_or_default();
        if utiles.is_empty() && utiles_pd.is_empty() {
            if m.ia_na.is_empty() && m.ia_pd.is_empty() {
                self.interfaces[idx].anotar(String::from("DHCPv6: la respuesta no trae asociación de identidad"));
                return;
            }
            let fallo = m.ia_na.iter().filter_map(|ia| ia.estado.clone()).chain(m.ia_pd.iter().filter_map(|ia| ia.estado.clone())).find(|(c, _)| *c != dhcp6::estado::EXITO);
            if fallo.is_some() {
                // El servidor dijo que no hay (sin direcciones, sin prefijos, sin asociación): se espera y se reintenta.
                self.interfaces[idx].anotar(format!("DHCPv6: el servidor no dio lo pedido ({})", fallo.map_or(String::new(), |(c, t)| format!("estado {} {}", c, t))));
                self.dhcp6_reiniciar(idx);
                let d = &mut self.interfaces[idx].v6.dhcp;
                d.fase = Fase::Espera;
                d.proximo = ahora + ESPERA_REINICIO;
                return;
            }
            self.interfaces[idx].anotar(String::from("DHCPv6: la respuesta no trae direcciones ni prefijos útiles"));
            return;
        }
        // T1 y T2: los del servidor o la mitad y 4/5 de la vida preferida más corta.
        let corta = utiles.iter().map(|a| a.preferida_s).chain(utiles_pd.iter().map(|p| p.preferida_s)).min().unwrap_or(0);
        let (t1_s, t2_s) = {
            let (t1, t2) = ia_na.map(|ia| (ia.t1, ia.t2)).or_else(|| ia_pd.map(|ia| (ia.t1, ia.t2))).unwrap_or((0, 0));
            (if t1 != 0 { t1 } else { corta / 2 }, if t2 != 0 { t2 } else { corta / 5 * 4 })
        };
        let infinito = utiles.iter().map(|a| a.valida_s).chain(utiles_pd.iter().map(|p| p.valida_s)).all(|v| v == u32::MAX);
        let mut nuevas: Vec<Ip6> = Vec::new();
        for a in &utiles {
            let (pref, val) = (vence_en(ahora, a.preferida_s), vence_en(ahora, a.valida_s));
            let existia = self.interfaces[idx].v6.buscar(&a.dir).is_some();
            if self.agregar_dir6(idx, a.dir, 128, origen_direccion6::DHCP6, pref, val, [0; 16], 0).is_ok() {
                nuevas.push(a.dir);
                if !existia {
                    let t = texto_ip6(&a.dir);
                    self.interfaces[idx].anotar(format!("DHCPv6: dirección {} por {} s (en prueba de duplicado)", t, a.valida_s));
                } else if let Some(p) = self.interfaces[idx].v6.buscar(&a.dir) {
                    let d = &mut self.interfaces[idx].v6.dirs[p];
                    if d.estado == estado_direccion6::DEPRECADA && pref > ahora {
                        d.estado = estado_direccion6::PREFERIDA;
                    }
                }
            }
        }
        // Las que el servidor ya no menciona se quitan.
        let anteriores: Vec<Ip6> = self.interfaces[idx].v6.dhcp.direcciones.clone();
        for a in anteriores {
            if !nuevas.contains(&a) {
                if let Some(p) = self.interfaces[idx].v6.buscar(&a) {
                    self.quitar_dir6(idx, p);
                }
            }
        }
        let delegados: Vec<PrefijoDelegado> = utiles_pd
            .iter()
            .map(|p| PrefijoDelegado { prefijo: p.prefijo, largo: p.largo, preferido_hasta: vence_en(ahora, p.preferida_s), valido_hasta: vence_en(ahora, p.valida_s) })
            .collect();
        for p in &delegados {
            let nuevo = !self.interfaces[idx].v6.dhcp.prefijos.iter().any(|x| x.prefijo == p.prefijo && x.largo == p.largo);
            if nuevo {
                let t = texto_ip6(&p.prefijo);
                self.interfaces[idx].anotar(format!("DHCPv6: prefijo delegado {}/{}", t, p.largo));
            }
        }
        let valida_max = utiles.iter().map(|a| a.valida_s).chain(utiles_pd.iter().map(|p| p.valida_s)).max().unwrap_or(0);
        let d = &mut self.interfaces[idx].v6.dhcp;
        d.direcciones = nuevas;
        d.prefijos = delegados;
        d.fase = Fase::Asignado;
        d.intentos = 0;
        d.t1 = if infinito || t1_s == u32::MAX { 0 } else { vence_en(ahora, t1_s) };
        d.t2 = if infinito || t2_s == u32::MAX { 0 } else { vence_en(ahora, t2_s) };
        d.valida_hasta = if infinito { i64::MAX } else { vence_en(ahora, valida_max) };
        d.proximo = if d.t1 == 0 { 0 } else { d.t1 };
        if !m.dns.is_empty() {
            d.dns = m.dns.clone();
        }
        if !m.dominios.is_empty() {
            d.dominios = m.dominios.clone();
        }
        d.dns_hasta = d.valida_hasta;
        let (n, np, r) = (self.interfaces[idx].v6.dhcp.direcciones.len(), self.interfaces[idx].v6.dhcp.prefijos.len(), quedan_s(self.interfaces[idx].v6.dhcp.valida_hasta, ahora));
        self.interfaces[idx].anotar(format!("DHCPv6: {} dirección(es) y {} prefijo(s) por {} s", n, np, r));
        self.avisar_direcciones6(idx);
    }

    /// Lo que toca cuando vence el temporizador del cliente.
    pub fn dhcp6_tareas(&mut self, idx: usize, ahora: i64) {
        self.dhcp6_liberaciones(idx, ahora);
        let (fase, proximo) = {
            let d = &self.interfaces[idx].v6.dhcp;
            (d.fase, d.proximo)
        };
        if proximo == 0 || ahora < proximo {
            return;
        }
        match fase {
            Fase::Inactivo => self.interfaces[idx].v6.dhcp.proximo = 0,
            Fase::Espera => {
                let d = &mut self.interfaces[idx].v6.dhcp;
                *d = d.nuevo_con_info();
                self.dhcp6_evaluar(idx);
            }
            Fase::Solicitando => {
                // Con una oferta guardada, se pide a la mejor al vencer la primera espera.
                if self.interfaces[idx].v6.dhcp.oferta.is_some() && self.interfaces[idx].v6.dhcp.intentos > 0 {
                    self.dhcp6_pedir(idx, ahora);
                    self.dhcp6_tareas(idx, ahora);
                    return;
                }
                self.dhcp6_retransmitir(idx, ahora, dhcp6::tipo::SOLICIT, &T_SOLICIT, false, true);
            }
            Fase::Pidiendo => {
                if self.interfaces[idx].v6.dhcp.intentos >= T_REQUEST.mrc {
                    // Ya no contesta: se vuelve a buscar.
                    self.interfaces[idx].anotar(String::from("DHCPv6: el servidor no contestó al REQUEST; se vuelve a SOLICIT"));
                    let d = &mut self.interfaces[idx].v6.dhcp;
                    *d = d.nuevo_con_info();
                    self.dhcp6_evaluar(idx);
                    return;
                }
                self.dhcp6_retransmitir(idx, ahora, dhcp6::tipo::REQUEST, &T_REQUEST, true, false);
            }
            Fase::Asignado => {
                let xid = self.tcp.azar.u32() & 0x00ff_ffff;
                let d = &mut self.interfaces[idx].v6.dhcp;
                d.fase = Fase::Renovando;
                d.xid = xid;
                d.intentos = 0;
                d.rt = 0;
                d.inicio = ahora;
                d.proximo = ahora;
                self.interfaces[idx].anotar(String::from("DHCPv6: T1, se renueva con el servidor (RENEW)"));
                self.dhcp6_tareas(idx, ahora);
            }
            Fase::Renovando => {
                let t2 = self.interfaces[idx].v6.dhcp.t2;
                if t2 != 0 && ahora >= t2 {
                    let xid = self.tcp.azar.u32() & 0x00ff_ffff;
                    let d = &mut self.interfaces[idx].v6.dhcp;
                    d.fase = Fase::Reenlazando;
                    d.xid = xid;
                    d.intentos = 0;
                    d.rt = 0;
                    d.inicio = ahora;
                    d.proximo = ahora;
                    self.interfaces[idx].anotar(String::from("DHCPv6: T2, se pide a cualquier servidor (REBIND)"));
                    self.dhcp6_tareas(idx, ahora);
                    return;
                }
                self.dhcp6_retransmitir(idx, ahora, dhcp6::tipo::RENEW, &T_RENEW, true, false);
            }
            Fase::Reenlazando => {
                let hasta = self.interfaces[idx].v6.dhcp.valida_hasta;
                if hasta != i64::MAX && ahora >= hasta {
                    self.interfaces[idx].anotar(String::from("DHCPv6: el arrendamiento venció; se pierden las direcciones"));
                    self.dhcp6_reiniciar(idx);
                    self.dhcp6_evaluar(idx);
                    return;
                }
                self.dhcp6_retransmitir(idx, ahora, dhcp6::tipo::REBIND, &T_RENEW, false, false);
            }
            Fase::Confirmando => {
                if ahora >= self.interfaces[idx].v6.dhcp.limite {
                    // Sin respuesta en 10 s: se siguen usando las direcciones con sus vidas.
                    let d = &mut self.interfaces[idx].v6.dhcp;
                    d.fase = Fase::Asignado;
                    d.proximo = d.t1.max(ahora + SEGUNDO);
                    self.interfaces[idx].anotar(String::from("DHCPv6: nadie contestó al CONFIRM; se siguen usando las direcciones"));
                    return;
                }
                self.dhcp6_retransmitir(idx, ahora, dhcp6::tipo::CONFIRM, &T_CONFIRM, false, false);
            }
            Fase::Informando => self.dhcp6_retransmitir(idx, ahora, dhcp6::tipo::INFORMATION_REQUEST, &T_INFO, false, false),
            Fase::Informado => {
                let xid = self.tcp.azar.u32() & 0x00ff_ffff;
                let d = &mut self.interfaces[idx].v6.dhcp;
                d.fase = Fase::Informando;
                d.xid = xid;
                d.intentos = 0;
                d.rt = 0;
                d.inicio = ahora;
                d.proximo = ahora;
                self.dhcp6_tareas(idx, ahora);
            }
        }
    }

    /// Manda el mensaje y arma la próxima espera.
    fn dhcp6_retransmitir(&mut self, idx: usize, ahora: i64, tipo: u8, t: &Tiempos, con_servidor: bool, solo_positivo: bool) {
        if !(self.usable6(idx) && self.interfaces[idx].v6.enlace_local().is_some()) {
            // Sin dirección de enlace local usable no hay con qué mandar: se espera.
            self.interfaces[idx].v6.dhcp.proximo = ahora + SEGUNDO;
            return;
        }
        let (intentos, anterior) = {
            let d = &self.interfaces[idx].v6.dhcp;
            (d.intentos, d.rt)
        };
        let rt = self.siguiente_rt(anterior, t, intentos == 0, solo_positivo);
        let m = self.dhcp6_mensaje(idx, tipo, con_servidor);
        self.dhcp6_enviar(idx, &m);
        let d = &mut self.interfaces[idx].v6.dhcp;
        d.intentos += 1;
        d.rt = rt;
        d.proximo = ahora + rt;
    }

    /// El texto del detalle de DHCPv6.
    pub fn detalle_dhcp6(&self, idx: usize) -> String {
        let ahora = monotonico();
        let d = &self.interfaces[idx].v6.dhcp;
        let mut t = format!("  DHCPv6: {}, {} mensajes enviados", d.fase.nombre(), d.contador_tramas);
        if !d.direcciones.is_empty() {
            t.push_str(&format!(", direcciones {}", d.direcciones.iter().map(texto_ip6).collect::<Vec<_>>().join(" ")));
            t.push_str(&format!(", válidas {} s", quedan_s(d.valida_hasta, ahora)));
        }
        for p in &d.prefijos {
            t.push_str(&format!(", prefijo delegado {}/{} (válido {} s)", texto_ip6(&p.prefijo), p.largo, quedan_s(p.valido_hasta, ahora)));
        }
        if !d.dns.is_empty() {
            t.push_str(&format!(", DNS {}", d.dns.iter().map(texto_ip6).collect::<Vec<_>>().join(" ")));
        }
        if !d.dominios.is_empty() {
            t.push_str(&format!(", dominios {}", d.dominios.join(" ")));
        }
        for l in &self.interfaces[idx].v6.liberaciones {
            t.push_str(&format!(", RELEASE en curso ({} de {} intentos)", l.intentos, T_RELEASE.mrc));
        }
        if let Some((c, s)) = &d.ultimo_estado {
            t.push_str(&format!(", último estado {} {}", c, s));
        }
        t.push('\n');
        t
    }
}
