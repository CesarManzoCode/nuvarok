//! El MTU del camino: el aviso por ICMP (RFC 1191) y el descubrimiento **sin
//! ICMP** con sondas de la propia capa TCP (PLPMTUD, RFC 4821 y RFC 8899).
//!
//! El descubrimiento clásico depende de que cada router que no puede pasar un
//! paquete con «no fragmentar» mande un ICMP «fragmentación necesaria». Muchos
//! cortafuegos tiran esos ICMP: el camino se vuelve un **agujero negro** donde
//! los segmentos grandes desaparecen sin aviso y la conexión se queda
//! retransmitiendo lo mismo hasta rendirse. PLPMTUD no espera ningún aviso:
//! deduce el MTU de lo que llega y lo que no.
//!
//! # ICMP (`fijar_mtu`)
//! El servicio llama a `fijar_mtu` cuando llega un «fragmentación necesaria»
//! creíble (RFC 5927). El MTU baja, todo lo que estaba en vuelo se da por
//! perdido y sale otra vez con el tamaño nuevo, sin tratarlo como congestión.
//! El valor también acota la búsqueda del sondeo (RFC 8899 4.6.2), y si el
//! aviso era de una sonda, la sonda falla.
//!
//! # Agujero negro (RFC 4821 7.7)
//! Si el RTO vence **dos veces seguidas** retransmitiendo un segmento más
//! grande que el del piso de sondeo, se supone un agujero negro: el MTU baja
//! al **piso** (MSS 1024 en IPv4, como Linux, o sea MTU 1064; el MTU mínimo de
//! IPv6, 1280), todo se vuelve a mandar con ese tamaño, y el techo de la
//! búsqueda queda justo debajo del MTU que falló.
//!
//! # Búsqueda hacia arriba (RFC 4821 7.2 a 7.6, RFC 8899 5)
//! Mientras el MTU esté por debajo del techo (al principio, el MTU de la
//! interfaz con que se creó la conexión, `Parametros.mtu`, y lo que el otro
//! acepta por su MSS), se busca por **bisección**: la sonda prueba el punto
//! medio entre el MTU actual y el techo. Una sonda es un segmento de **datos
//! nuevos** más grande que el MSS de ese momento, con «no fragmentar» como todo
//! TCP aquí, y solo sale cuando:
//! - no hay otra sonda en vuelo, ni recuperación, ni nada dado por perdido;
//! - hay en la cola datos **de sobra**: la sonda más dos segmentos detrás, para
//!   que si la sonda se pierde lo de atrás lo diga (SACK, RACK o ACK repetidos)
//!   sin esperar al RTO;
//! - la ventana del otro lado y la de congestión la dejan.
//!
//! **Sonda confirmada** (llegó por el ACK acumulado o por SACK, sin haberse
//! reenviado): el MTU sube a su tamaño. **Sonda perdida** (la da por perdida
//! RACK, la regla de los SACK, tres ACK repetidos, o el RTO cuando la sonda es
//! lo primero sin confirmar): el techo baja a un byte menos que la sonda, los
//! datos de la sonda se mandan de nuevo en segmentos del tamaño de siempre, y
//! **no** se reduce la ventana de congestión ni cuenta como pérdida de
//! congestión (el camino no se congestionó: el paquete no cabía). Si junto con
//! la sonda se perdió otra cosa, o se reenvió parte de ella, la sonda no
//! prueba nada y se olvida sin tocar el techo.
//!
//! La búsqueda termina cuando entre el MTU y el techo quedan menos de 32
//! bytes. Si el MTU quedó por debajo del máximo, cada **10 minutos** el techo
//! vuelve al máximo y se busca de nuevo (RFC 1191 6.3, RFC 8899 5.1.1); igual
//! tras bajar por ICMP. `Parametros.sondeo_mtu = false` apaga las sondas y la
//! detección de agujeros negros (el ICMP sigue valiendo).
//!
//! El MTU que el sondeo fija (al subir con una sonda o al bajar por un agujero
//! negro) queda para el servicio en `tomar_mtu_aprendido`, que lo recuerda por
//! destino.

use super::*;
use crate::trama::SegmentoTcp;
use marcador::mayor_igual;

/// El MSS del piso de sondeo en IPv4 (el `tcp_base_mss` de Linux).
pub const MSS_BASE_SONDEO_V4: usize = 1024;
/// El piso en IPv6: el MTU mínimo que todo enlace IPv6 garantiza (RFC 8200 5).
pub const MTU_PISO_V6: usize = 1280;
/// La búsqueda termina cuando el MTU y el techo están más cerca que esto.
pub const PASO_MTU: usize = 32;

impl Tcb {
    /// El MTU al que se baja ante un agujero negro.
    fn mtu_piso(&self) -> usize {
        let piso = if self.cabecera_ip <= 20 { MSS_BASE_SONDEO_V4 + self.cabecera_ip + 20 } else { MTU_PISO_V6 };
        piso.min(self.mtu_max)
    }

    /// Lo más alto que puede llegar el MTU: el de la interfaz y lo que el otro acepta.
    fn mtu_max_efectivo(&self) -> usize {
        self.mtu_max.min(self.mss_otro.saturating_add(self.cabecera_ip + 20))
    }

    /// El techo de la búsqueda.
    fn techo_sondeo(&self) -> usize {
        self.mtu_techo.min(self.mtu_max_efectivo())
    }

    /// Da por perdido todo `[ini, fin)` sin juzgarlo como congestión (MTU que
    /// baja, sonda que no cupo).
    fn perder_sin_congestion(&mut self, ini: u32, fin: u32) {
        let mut v = core::mem::take(&mut self.marcados);
        v.clear();
        self.registro.marcar_perdido(ini, fin, true, &mut v);
        v.clear();
        self.marcados = v;
    }

    /// El camino admite menos que el MTU supuesto (ICMP «fragmentación necesaria»,
    /// RFC 1191): baja el tamaño de segmento y manda de nuevo lo que estaba en
    /// vuelo con el tamaño nuevo, sin tratarlo como congestión. Devuelve si el
    /// MTU de la conexión bajó.
    pub fn fijar_mtu(&mut self, mtu: usize) -> bool {
        if mtu < self.cabecera_ip + 20 + MSS_MINIMO {
            return false;
        }
        // El aviso también es un techo para la búsqueda (RFC 8899 4.6.2).
        if mtu < self.mtu_techo {
            self.mtu_techo = mtu;
        }
        if let Some(s) = self.sonda {
            if mtu < s.mtu {
                // El aviso es de la sonda (o la deja sin sentido).
                self.sonda = None;
                self.perder_sin_congestion(s.ini, s.fin);
            }
        }
        if mtu >= self.mtu_ruta {
            return false;
        }
        self.mtu_ruta = mtu;
        if self.snd_una != self.snd_max {
            self.perder_sin_congestion(self.snd_una, self.snd_max);
            self.rtt_tiempo = None;
        }
        true
    }

    /// El último MTU del camino que fijó el sondeo (y lo borra), para que el
    /// servicio lo recuerde por destino.
    pub fn tomar_mtu_aprendido(&mut self) -> Option<usize> {
        self.mtu_aprendido.take()
    }

    /// Venció el RTO con una sonda en vuelo. Si la sonda es lo primero sin
    /// confirmar, fue ella la que no llegó: falla sin que cuente como
    /// congestión (y sin retroceso del RTO), y devuelve `true`. Si no, la
    /// sonda no prueba nada y se olvida.
    pub(super) fn sonda_vencida_por_rto(&mut self, ahora: i64) -> bool {
        let Some(s) = self.sonda else { return false };
        if self.snd_una == s.ini && !self.registro.todo_sacado(s.ini, s.fin) {
            self.sonda_perdida(false);
            self.reenvio_forzado = true;
            self.rtt_tiempo = None;
            self.t_rexmit = ahora.saturating_add(self.rto);
            return true;
        }
        self.sonda = None;
        false
    }

    /// La sonda se dio por perdida. `mezclada`: junto con ella se perdió otra
    /// cosa, así que no se sabe si fue por el tamaño.
    pub(super) fn sonda_perdida(&mut self, mezclada: bool) {
        let Some(s) = self.sonda.take() else { return };
        if !mezclada {
            self.mtu_techo = self.mtu_techo.min(s.mtu.saturating_sub(1));
        }
        // Sus datos salen otra vez en segmentos del tamaño de siempre.
        self.perder_sin_congestion(s.ini, s.fin);
    }

    /// ¿Llegó la sonda? Entonces el camino admite su tamaño.
    pub(super) fn revisar_sonda(&mut self) {
        let Some(s) = self.sonda else { return };
        if mayor_igual(self.snd_una, s.fin) || self.registro.todo_sacado(s.ini, s.fin) {
            self.sonda = None;
            if s.mtu > self.mtu_ruta {
                self.mtu_ruta = s.mtu;
                self.mtu_aprendido = Some(s.mtu);
            }
        }
    }

    /// Dos RTO seguidos retransmitiendo un segmento más grande que el piso:
    /// agujero negro (RFC 4821 7.7).
    pub(super) fn detectar_agujero_negro(&mut self, ahora: i64) {
        if !self.sondeo_mtu || self.retrans < 2 {
            return;
        }
        let piso = self.mtu_piso();
        if self.mtu_ruta <= piso {
            return;
        }
        let Some(p) = self.registro.primero() else { return };
        if (p.largo() as usize) <= self.mss_datos_para(piso) {
            return;
        }
        let antes = self.mtu_ruta;
        self.mtu_ruta = piso;
        self.mtu_techo = self.mtu_techo.min(antes.saturating_sub(1));
        self.sonda = None;
        self.mtu_aprendido = Some(piso);
        self.perder_sin_congestion(self.snd_una, self.snd_max);
        self.rtt_tiempo = None;
        self.revisar_busqueda_mtu(ahora);
    }

    /// Si la búsqueda terminó con el MTU por debajo del máximo, arma el
    /// reintento de 10 minutos.
    pub(super) fn revisar_busqueda_mtu(&mut self, ahora: i64) {
        if !self.sondeo_mtu || self.mtu_ruta >= self.mtu_max_efectivo() {
            self.t_mtu = 0;
            return;
        }
        if self.techo_sondeo() < self.mtu_ruta.saturating_add(PASO_MTU) {
            if self.t_mtu == 0 {
                self.t_mtu = ahora.saturating_add(REINTENTO_MTU);
            }
        } else {
            self.t_mtu = 0;
        }
    }

    /// Venció el reintento: el techo vuelve al máximo y la búsqueda sigue con
    /// las próximas sondas.
    pub(super) fn reintentar_mtu(&mut self) {
        self.mtu_techo = self.mtu_max;
    }

    /// Manda una sonda de MTU si toca. Devuelve si salió.
    pub(super) fn enviar_sonda_mtu(&mut self, ahora: i64, sal: &mut Vec<SegmentoTcp>) -> bool {
        if !self.sondeo_mtu
            || self.sonda.is_some()
            || self.en_recup
            || self.fin_enviado
            || self.registro.perdidos() > 0
            || !matches!(self.estado, Estado::Establecida | Estado::EsperaCierre)
        {
            return false;
        }
        let techo = self.techo_sondeo();
        if techo < self.mtu_ruta.saturating_add(PASO_MTU) {
            return false;
        }
        let mtu = self.mtu_ruta + (techo - self.mtu_ruta).div_ceil(2);
        let opciones = if self.ts_ok { largo_opciones_tcp(true, 0) } else { 0 };
        let len = mtu.saturating_sub(self.cabecera_ip + 20 + opciones);
        let mss = self.mss_datos();
        if len <= mss {
            return false;
        }
        let desde = self.snd_nxt.wrapping_sub(self.snd_una) as usize;
        let pendiente = self.env.len().saturating_sub(desde);
        let usable = i64::from(self.snd_wnd) - desde as i64;
        if pendiente < len.saturating_add(2 * mss) || usable < len as i64 || !self.cupo(len) {
            return false;
        }
        self.reiniciar_si_inactiva(ahora, mss);
        let datos = self.copiar_env(desde, len);
        let seq = self.snd_nxt;
        // `crear_seg` quita los bloques SACK que no quepan en el MSS de siempre:
        // la sonda mide exactamente `mtu`.
        let mut seg = self.crear_seg(ahora, seq, 0, datos, true);
        // La sonda son datos nuevos: va con ECT(0) si se negoció ECN.
        seg.ect = self.ecn_ok;
        sal.push(seg);
        self.snd_nxt = self.snd_nxt.wrapping_add(len as u32);
        if mayor(self.snd_nxt, self.snd_max) {
            self.snd_max = self.snd_nxt;
        }
        self.registro.anotar(seq, self.snd_nxt, ahora, false);
        self.sonda = Some(SondaMtu { ini: seq, fin: self.snd_nxt, mtu });
        self.sondas_mtu = self.sondas_mtu.saturating_add(1);
        if self.t_rexmit == 0 {
            self.t_rexmit = ahora.saturating_add(self.rto);
        }
        if !self.ts_ok && self.rtt_tiempo.is_none() {
            self.rtt_tiempo = Some((self.snd_nxt, ahora));
        }
        self.seg_tx += 1;
        self.ultimo_envio = ahora;
        true
    }
}
