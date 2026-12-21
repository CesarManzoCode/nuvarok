//! Detección de pérdida por tiempo: **RACK** con **TLP** (RFC 8985).
//!
//! Las reglas clásicas cuentan: tres ACK repetidos (RFC 5681) o tres
//! segmentos confirmados por SACK por encima de un hueco (RFC 6675). Fallan en
//! dos casos comunes: cuando se pierde una **retransmisión** (el hueco sigue
//! ahí y nada vuelve a contar) y cuando se pierde el **final** de una ráfaga
//! (no hay nada detrás que genere ACK repetidos). En los dos, lo único que
//! queda es el RTO, que vacía la ventana y espera de más.
//!
//! # RACK (RFC 8985 6)
//! La idea es el **tiempo de envío**: si un segmento enviado *después* que
//! otro ya llegó, el anterior se da por perdido cuando pasó un RTT más un
//! margen de reordenamiento desde que salió. Lo que cuenta es el instante de
//! envío, no el número de secuencia, así que una retransmisión (que tiene un
//! instante nuevo en el registro) se da por perdida igual que un original.
//!
//! Con cada ACK:
//! 1. Por cada segmento que el ACK entregó por primera vez (acumulado o SACK):
//!    si fue retransmitido y el ACK puede ser del original (el eco de la marca
//!    de tiempo es anterior al reenvío, o el RTT medido es menor que el mínimo),
//!    se ignora; si no, y es el envío más reciente que se sabe entregado, pasa
//!    a ser `RACK.xmit_ts`/`RACK.end_seq` con su RTT (`RACK.rtt`).
//! 2. **Reordenamiento**: si un segmento no retransmitido llega por debajo de
//!    lo más alto ya entregado (`RACK.fack`), la red reordena.
//! 3. **Ventana de reordenamiento** `reo_wnd = min_RTT/4 · mult`, a lo más
//!    SRTT. Sin reordenamiento visto, vale 0 durante una recuperación o si ya
//!    hay tres segmentos confirmados por SACK (ahí se confía en el conteo).
//!    `mult` sube 1 por cada ronda de ida y vuelta en que llegó un D-SACK (una
//!    retransmisión de más: la ventana era corta) y vuelve a 1 después de 16
//!    recuperaciones sin D-SACK.
//! 4. **Pérdidas**: todo segmento en vuelo enviado antes que `RACK.xmit_ts`
//!    (a igual instante, el de número menor) se da por perdido si
//!    `envío + RACK.rtt + reo_wnd ≤ ahora`; si le falta, se arma el
//!    **temporizador de reordenamiento** con lo que le falta al más próximo.
//!
//! Funciona sin SACK (con el ACK acumulado y la marca de tiempo; ahí sirve
//! sobre todo para las retransmisiones) y convive con RFC 6675 y NewReno:
//! todas las reglas marcan el mismo registro (`registro.rs`) y la salida
//! retransmite de ahí. Las pérdidas que no son la sonda de MTU empiezan la
//! recuperación rápida (PRR). Al vencer el RTO (6.3) se da por perdido el
//! primer segmento y los que, por la misma regla del tiempo, ya debían haber
//! llegado; con dos vencimientos seguidos, todo.
//!
//! # TLP: sonda de cola (RFC 8985 7)
//! Cuando hay datos en vuelo, no hay recuperación en curso ni nada confirmado
//! por SACK, al mandar datos nuevos o al confirmarse datos nuevos se arma el
//! **PTO** = 2·SRTT, más la espera del peor ACK retrasado (200 ms) si en vuelo
//! hay un solo segmento, o más 10 ms (la granularidad de los temporizadores,
//! como hace Linux) si hay más; sin RTT medido, 1 s. Nunca pasa del RTO.
//!
//! Al vencer, sale **una sola sonda**: un segmento de datos nuevos si hay y la
//! ventana del otro lado deja (sin mirar la de congestión ni Nagle), o si no,
//! otra vez el último segmento enviado. Se vuelve a armar el RTO y no se arma
//! otra sonda hasta resolver esta. La sonda provoca un ACK (con SACK), y con
//! él RACK encuentra lo que faltaba del final de la ráfaga sin esperar al RTO.
//!
//! Para no tomar la sonda por una pérdida real (7.4): si fue de datos nuevos,
//! nada que decidir; si fue una retransmisión y vuelve un D-SACK de ella, el
//! original había llegado: no hubo pérdida y la ventana no cambia; si el ACK
//! pasa más allá de la sonda sin D-SACK, la sonda reparó una pérdida y la
//! ventana se reduce una vez (como una pérdida, sin retransmitir más); un ACK
//! repetido sin SACK no permite saberlo y la sonda se olvida.

use super::*;
use crate::trama::SegmentoTcp;
use marcador::mayor_igual;

/// Recuperaciones sin D-SACK que hacen volver la ventana de reordenamiento a su valor base (RFC 8985 6.2).
pub const RACK_PERSISTENCIA: u32 = 16;
/// El peor ACK retrasado del otro lado, que el PTO espera si en vuelo hay un solo segmento (RFC 8985 7.2).
pub const TLP_ACK_RETRASADO: i64 = 200 * MS;
/// Margen del PTO con más de un segmento en vuelo: la granularidad del reloj
/// del servicio y de su bucle (Linux usa dos tics).
pub const TLP_MARGEN: i64 = 10 * MS;
/// El PTO cuando todavía no hay RTT medido.
pub const PTO_SIN_RTT: i64 = SEG;

/// `t1, s1` se envió después que `t2, s2` (a igual instante, el de número más alto).
fn enviado_despues(t1: i64, s1: u32, t2: i64, s2: u32) -> bool {
    t1 > t2 || (t1 == t2 && mayor(s1, s2))
}

impl Tcb {
    /// Da por perdido `[ini, fin)` en el registro. Devuelve si la pérdida es de
    /// congestión: algo que no es la sonda de MTU (la sonda perdida baja el
    /// techo de la búsqueda y se manda de nuevo en segmentos normales).
    pub(super) fn marcar_perdido(&mut self, ini: u32, fin: u32, incluir_retransmitidos: bool) -> bool {
        let mut nuevos = core::mem::take(&mut self.marcados);
        nuevos.clear();
        self.registro.marcar_perdido(ini, fin, incluir_retransmitidos, &mut nuevos);
        let mut congestion = false;
        let mut sonda = false;
        for &(a, b) in &nuevos {
            match self.sonda {
                Some(s) if menor(a, s.fin) && mayor(b, s.ini) => {
                    sonda = true;
                    if menor(a, s.ini) || mayor(b, s.fin) {
                        congestion = true;
                    }
                }
                _ => congestion = true,
            }
        }
        self.marcados = nuevos;
        if sonda {
            self.sonda_perdida(congestion);
        }
        congestion
    }

    /// Lo que se da por perdido con este ACK: la regla de los SACK por encima
    /// del hueco (RFC 6675) y RACK. Devuelve si hubo pérdida de congestión.
    pub(super) fn detectar_perdidas(&mut self, tsecr: Option<u32>, dsack: bool, ahora: i64) -> bool {
        let mut congestion = false;
        if self.sack_ok && self.snd_una != self.snd_max && self.registro.sacados() > 0 {
            for (ini, fin) in self.marcador.huecos(self.snd_una, self.snd_max) {
                if self.perdido_por_sack(fin) {
                    congestion |= self.marcar_perdido(ini, fin, false);
                }
            }
        }
        self.rack_ventana_por_dsack(dsack);
        self.rack_actualizar(tsecr, ahora);
        congestion |= self.rack_detectar(ahora);
        congestion
    }

    /// Pasos 1 y 2: el envío más reciente entregado y el reordenamiento.
    fn rack_actualizar(&mut self, tsecr: Option<u32>, ahora: i64) {
        let mut entregados = core::mem::take(&mut self.entregados);
        let base = self.snd_una;
        entregados.sort_unstable_by_key(|e| e.fin.wrapping_sub(base) as i32);
        for e in &entregados {
            // Reordenamiento (RFC 8985 6.2, paso 3).
            if mayor(e.fin, self.rack_fack) {
                self.rack_fack = e.fin;
            } else if menor(e.fin, self.rack_fack) && !e.retransmitido {
                self.rack_reordenado = true;
            }
            let rtt = ahora.saturating_sub(e.t);
            if e.retransmitido {
                // ¿El ACK puede ser del envío original? Entonces no dice nada de este.
                if let Some(eco) = tsecr {
                    if menor(eco, self.ts_ahora(e.t)) {
                        continue;
                    }
                }
                if self.rtt_min != i64::MAX && rtt < self.rtt_min {
                    continue;
                }
            }
            let mas_nuevo = match self.rack {
                Some((t, fin)) => enviado_despues(e.t, e.fin, t, fin),
                None => true,
            };
            if mas_nuevo {
                self.rack = Some((e.t, e.fin));
                self.rack_rtt = rtt.max(1);
            }
        }
        entregados.clear();
        self.entregados = entregados;
    }

    /// Paso 4 (la parte del D-SACK): una ronda con D-SACK agranda la ventana.
    fn rack_ventana_por_dsack(&mut self, dsack: bool) {
        if let Some(r) = self.rack_ronda_dsack {
            if mayor_igual(self.snd_una, r) {
                self.rack_ronda_dsack = None;
            }
        }
        if dsack && self.rack_ronda_dsack.is_none() {
            self.rack_ronda_dsack = Some(self.snd_nxt);
            self.rack_mult = self.rack_mult.saturating_add(1);
            self.rack_persist = RACK_PERSISTENCIA;
        }
    }

    /// Al salir de una recuperación (rápida o por RTO): tras 16 sin D-SACK, la
    /// ventana de reordenamiento vuelve a su valor base.
    pub(super) fn rack_fin_de_recuperacion(&mut self) {
        self.rack_persist = self.rack_persist.saturating_sub(1);
        if self.rack_persist == 0 {
            self.rack_mult = 1;
            self.rack_persist = RACK_PERSISTENCIA;
        }
    }

    /// La ventana de reordenamiento (RFC 8985 6.2, paso 4).
    pub(super) fn reo_wnd(&self) -> i64 {
        if !self.rack_reordenado {
            if self.en_recup {
                return 0;
            }
            if self.registro.sacados() as usize >= 3 * self.mss_datos() {
                return 0;
            }
        }
        if self.rtt_min == i64::MAX {
            return 0;
        }
        let v = (self.rtt_min / 4).saturating_mul(i64::from(self.rack_mult));
        if self.srtt > 0 { v.min(self.srtt) } else { v }
    }

    /// Paso 5 y 6: da por perdido lo que ya debía haber llegado y arma el
    /// temporizador de reordenamiento para lo que todavía puede llegar.
    /// Devuelve si hubo pérdida de congestión.
    fn rack_detectar(&mut self, ahora: i64) -> bool {
        self.t_rack = 0;
        let Some((rack_t, rack_fin)) = self.rack else { return false };
        if self.registro.vacio() {
            return false;
        }
        let limite = self.rack_rtt.saturating_add(self.reo_wnd());
        let mut perdidos: Vec<(u32, u32)> = Vec::new();
        let mut espera = 0i64;
        let mut cuantos = 0u32;
        for tr in self.registro.tramos() {
            if tr.sacado || tr.perdido || !enviado_despues(rack_t, rack_fin, tr.t, tr.fin) {
                continue;
            }
            let falta = tr.t.saturating_add(limite).saturating_sub(ahora);
            if falta <= 0 {
                cuantos = cuantos.saturating_add(1);
                match perdidos.last_mut() {
                    Some(u) if u.1 == tr.ini => u.1 = tr.fin,
                    _ => perdidos.push((tr.ini, tr.fin)),
                }
            } else {
                espera = espera.max(falta);
            }
        }
        let mut congestion = false;
        for (a, b) in perdidos {
            congestion |= self.marcar_perdido(a, b, true);
        }
        self.rack_perdidas = self.rack_perdidas.saturating_add(cuantos);
        if espera > 0 {
            self.t_rack = ahora.saturating_add(espera);
            // Con una detección pendiente, la sonda de cola sobra (RFC 8985 7.2).
            self.t_tlp = 0;
        }
        congestion
    }

    /// Venció el temporizador de reordenamiento.
    pub(super) fn rack_reordenamiento_vencido(&mut self, ahora: i64) {
        if !matches!(self.estado, Estado::Establecida | Estado::EsperaCierre | Estado::FinEspera1 | Estado::Cerrando | Estado::UltimoAck) {
            return;
        }
        let congestion = self.rack_detectar(ahora);
        if congestion && !self.en_recup && self.snd_una != self.snd_max {
            self.entrar_recuperacion(ahora);
        }
    }

    /// Lo que se da por perdido al vencer el RTO (RFC 8985 6.3): el primer
    /// segmento, y los demás que por la regla del tiempo ya debían haber
    /// llegado. Con dos vencimientos seguidos, todo lo que está en vuelo.
    pub(super) fn perdidos_por_rto(&mut self, ahora: i64) {
        let mut v = core::mem::take(&mut self.marcados);
        v.clear();
        if self.retrans >= 2 {
            self.registro.marcar_perdido(self.snd_una, self.snd_max, true, &mut v);
        } else {
            if let Some(p) = self.registro.primero() {
                self.registro.marcar_perdido(p.ini, p.fin, true, &mut v);
            }
            let rtt = if self.rack_rtt > 0 { self.rack_rtt } else { self.srtt };
            let limite = rtt.saturating_add(self.reo_wnd());
            let viejos: Vec<(u32, u32)> = self
                .registro
                .tramos()
                .iter()
                .filter(|t| !t.sacado && !t.perdido && t.t.saturating_add(limite) <= ahora)
                .map(|t| (t.ini, t.fin))
                .collect();
            for (a, b) in viejos {
                self.registro.marcar_perdido(a, b, true, &mut v);
            }
        }
        v.clear();
        self.marcados = v;
    }

    // --- TLP ----------------------------------------------------------------------------------

    /// Arma (o vuelve a armar) el PTO si corresponde (RFC 8985 7.2).
    pub(super) fn armar_tlp(&mut self, ahora: i64) {
        self.t_tlp = 0;
        let estado_con_datos =
            matches!(self.estado, Estado::Establecida | Estado::EsperaCierre | Estado::FinEspera1 | Estado::Cerrando | Estado::UltimoAck);
        if !estado_con_datos
            || self.snd_una == self.snd_max
            || self.en_recup
            || self.tlp_fin.is_some()
            || self.t_rack != 0
            || self.registro.sacados() > 0
            || self.t_rexmit == 0
        {
            return;
        }
        let pto = if self.srtt > 0 {
            let extra = if self.en_vuelo() <= self.mss_datos() { TLP_ACK_RETRASADO } else { TLP_MARGEN };
            self.srtt.saturating_mul(2).saturating_add(extra)
        } else {
            PTO_SIN_RTT
        };
        self.t_tlp = ahora.saturating_add(pto).min(self.t_rexmit);
    }

    /// Venció el PTO: se pide la sonda (sale en la próxima `salida`) y se
    /// vuelve a armar el RTO desde ahora.
    pub(super) fn tlp_vencido(&mut self, ahora: i64) {
        let estado_con_datos =
            matches!(self.estado, Estado::Establecida | Estado::EsperaCierre | Estado::FinEspera1 | Estado::Cerrando | Estado::UltimoAck);
        if !estado_con_datos || self.snd_una == self.snd_max || self.en_recup || self.tlp_fin.is_some() {
            return;
        }
        self.tlp_pendiente = true;
        self.t_rexmit = ahora.saturating_add(self.rto);
    }

    /// Manda la sonda de cola (RFC 8985 7.3). Devuelve si salió.
    pub(super) fn enviar_tlp(&mut self, ahora: i64, sal: &mut Vec<SegmentoTcp>) -> bool {
        let mss = self.mss_datos();
        let desde = self.snd_nxt.wrapping_sub(self.snd_una) as usize;
        let pendiente = self.env.len().saturating_sub(desde);
        let usable = i64::from(self.snd_wnd) - desde as i64;
        if !self.fin_enviado && pendiente > 0 && usable > 0 {
            // Datos nuevos: el segmento más bajo que no salió, de hasta un MSS.
            let len = pendiente.min(mss).min(usable as usize);
            let todo = len == pendiente;
            let con_fin = self.fin_pendiente && todo && (usable as usize) > len;
            let datos = self.copiar_env(desde, len);
            let mut banderas = if todo { bt::PSH } else { 0 };
            if con_fin {
                banderas |= bt::FIN;
            }
            let seq = self.snd_nxt;
            let mut seg = self.crear_seg(ahora, seq, banderas, datos, true);
            // Son datos nuevos: van con ECT(0) si se negoció ECN.
            seg.ect = self.ecn_ok;
            sal.push(seg);
            self.snd_nxt = self.snd_nxt.wrapping_add(len as u32 + u32::from(con_fin));
            if mayor(self.snd_nxt, self.snd_max) {
                self.snd_max = self.snd_nxt;
            }
            if con_fin {
                self.fin_enviado = true;
            }
            self.registro.anotar(seq, self.snd_nxt, ahora, false);
            if !self.ts_ok && self.rtt_tiempo.is_none() {
                self.rtt_tiempo = Some((self.snd_nxt, ahora));
            }
            self.tlp_reenvio = false;
        } else {
            // Sin datos nuevos: otra vez el último segmento (hasta un MSS).
            let Some(u) = self.registro.ultimo() else { return false };
            let ini = if u.largo() as usize > mss { u.fin.wrapping_sub(mss as u32) } else { u.ini };
            let len = u.fin.wrapping_sub(ini) as usize;
            let desde = ini.wrapping_sub(self.snd_una) as usize;
            let datos_len = len.min(self.env.len().saturating_sub(desde));
            let con_fin = self.fin_enviado && desde + len > self.env.len();
            let datos = self.copiar_env(desde, datos_len);
            let mut banderas = 0;
            if con_fin {
                banderas |= bt::FIN;
            }
            if datos_len > 0 {
                banderas |= bt::PSH;
            }
            let seg = self.crear_seg(ahora, ini, banderas, datos, true);
            sal.push(seg);
            self.anotar_reenvio(ini, u.fin, ahora);
            self.seg_retrans = self.seg_retrans.saturating_add(1);
            self.rtt_tiempo = None;
            self.tlp_reenvio = true;
        }
        self.tlp_fin = Some(self.snd_max);
        self.tlp_enviados = self.tlp_enviados.saturating_add(1);
        self.seg_tx += 1;
        self.ultimo_envio = ahora;
        self.t_rexmit = ahora.saturating_add(self.rto);
        true
    }

    /// Lo que un ACK dice de la sonda de cola en el aire (RFC 8985 7.4).
    /// `repetido_sin_sack`: el ACK no avanzó y no trae bloques SACK.
    pub(super) fn tlp_procesar_ack(&mut self, ack: u32, dsack: Option<(u32, u32)>, repetido_sin_sack: bool) {
        let Some(fin) = self.tlp_fin else { return };
        if menor(ack, fin) {
            return;
        }
        if !self.tlp_reenvio {
            // La sonda fue de datos nuevos: nada que decidir.
            self.tlp_fin = None;
            return;
        }
        // D-SACK de la sonda: el original ya había llegado, no hubo pérdida.
        // (El bloque es de datos: si la sonda llevaba el FIN, termina uno antes.)
        if dsack.is_some_and(|(_, f)| f == fin || f.wrapping_add(1) == fin) {
            self.tlp_fin = None;
            return;
        }
        if mayor(ack, fin) {
            // El ACK pasó la sonda sin D-SACK: la sonda reparó una pérdida.
            self.tlp_fin = None;
            if !self.ventana_ya_reducida() {
                self.reducir_ventana();
            }
            return;
        }
        if repetido_sin_sack {
            self.tlp_fin = None;
        }
    }

    /// Anota en el registro una retransmisión de `[ini, fin)`. Si toca la sonda
    /// de MTU, la sonda ya no prueba nada (lo que llegue puede ser el reenvío).
    pub(super) fn anotar_reenvio(&mut self, ini: u32, fin: u32, ahora: i64) {
        if let Some(s) = self.sonda {
            if menor(ini, s.fin) && mayor(fin, s.ini) {
                self.sonda = None;
            }
        }
        self.registro.anotar(ini, fin, ahora, true);
    }
}
