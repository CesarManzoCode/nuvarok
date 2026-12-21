//! Lo que una conexión manda: SYN, retransmisiones, datos nuevos, FIN, ACK,
//! sondas y RST. Es una sola rutina (`salida`) que se llama después de cada
//! cosa que pasa (un segmento que llegó, un temporizador, una escritura) y
//! decide qué sale, en este orden:
//!
//! 1. un RST pendiente;
//! 2. el SYN o el SYN-ACK (con la negociación de ECN, `ecn.rs`);
//! 3. una sonda (ventana cero o keepalive: un ACK con el número `snd_una − 1`,
//!    que el otro lado contesta siempre);
//! 4. la **sonda de cola** (TLP, RFC 8985 7.3) si venció su plazo: un segmento
//!    de datos nuevos o, si no hay, el último que salió (`rack.rs`);
//! 5. **lo que se da por perdido** en el registro (`registro.rs`: RTO, tres ACK
//!    repetidos, RFC 6675, RACK, MTU), el más bajo primero, en segmentos de a
//!    lo más un MSS;
//! 6. la **sonda de MTU** (PLPMTUD, `sondeo_mtu.rs`), si toca y hay datos de sobra;
//! 7. **datos nuevos**, con Nagle, evitación del síndrome de ventana tonta del
//!    emisor, la ventana del otro lado y la de congestión; con ECT(0) y, tras
//!    una reducción por ECE, el CWR en el primero;
//! 8. el FIN, cuando ya salió todo lo anterior;
//! 9. un ACK solo, si hace falta y ningún segmento lo llevó (con ECE si hay que
//!    hacer eco de un CE).
//!
//! La cuota de la ventana de congestión es `pipe + len ≤ cwnd`, con `pipe` lo
//! enviado sin confirmar menos lo confirmado por SACK y lo dado por perdido
//! (RFC 6675); durante una recuperación rápida la da la reducción proporcional
//! de tasa (PRR, RFC 6937) en vez de la ventana. La primera retransmisión
//! tras un RTO y la sonda de cola salen aunque la ventana no deje.
//!
//! Todo lo que sale con datos o FIN se anota en el registro con su instante;
//! lo que ya estaba anotado queda como retransmitido.

use alloc::vec::Vec;

use super::*;
use crate::trama::SegmentoTcp;
use marcador::maximo;

/// Segmentos que una sola llamada puede producir (seguro contra bucles).
const MAX_SEGMENTOS: usize = 4096;

impl Tcb {
    /// Produce los segmentos que hay que mandar ahora y los agrega a `sal`.
    pub fn salida(&mut self, ahora: i64, sal: &mut Vec<SegmentoTcp>) {
        if let Some((seq, ack, con_ack)) = self.rst_pendiente.take() {
            sal.push(self.segmento_rst(seq, ack, con_ack));
            self.seg_tx += 1;
        }
        match self.estado {
            Estado::Cerrada => return,
            Estado::SynEnviado | Estado::SynRecibido => {
                if self.syn_pendiente {
                    self.emitir_syn(ahora, sal);
                }
                return;
            }
            Estado::EsperaTiempo => {
                if self.ack_ahora {
                    let seq = self.snd_nxt;
                    let seg = self.crear_seg(ahora, seq, 0, Vec::new(), true);
                    sal.push(seg);
                    self.seg_tx += 1;
                }
                return;
            }
            _ => {}
        }
        let mss = self.mss_datos();
        let mut n = 0usize;
        let mut nuevos = 0usize;

        // Sonda: ventana cero o keepalive.
        if self.sonda_pendiente {
            self.sonda_pendiente = false;
            let seq = self.snd_una.wrapping_sub(1);
            let seg = self.crear_seg(ahora, seq, 0, Vec::new(), false);
            sal.push(seg);
            self.seg_tx += 1;
        }

        // La sonda de cola (no cuenta para la ventana: RFC 8985 7.3).
        if self.tlp_pendiente {
            self.tlp_pendiente = false;
            if self.enviar_tlp(ahora, sal) {
                n += 1;
            }
        }

        // Retransmisiones de lo que se da por perdido.
        let mut bloqueado = false;
        while n < MAX_SEGMENTOS {
            let Some((ini, len)) = self.registro.primero_perdido(mss) else { break };
            if !self.reenvio_forzado && !self.cupo(len) {
                bloqueado = true;
                break;
            }
            self.reenvio_forzado = false;
            let desde = ini.wrapping_sub(self.snd_una) as usize;
            let datos_len = len.min(self.env.len().saturating_sub(desde));
            let con_fin = self.fin_enviado && desde + len > self.env.len();
            let datos = self.copiar_env(desde, datos_len);
            let mut banderas = 0;
            if con_fin {
                banderas |= bt::FIN;
            }
            if datos_len > 0 && desde + datos_len >= self.env.len() {
                banderas |= bt::PSH;
            }
            let seg = self.crear_seg(ahora, ini, banderas, datos, true);
            sal.push(seg);
            self.anotar_reenvio(ini, ini.wrapping_add(len as u32), ahora);
            self.prr_enviado += len;
            self.seg_retrans += 1;
            self.seg_tx += 1;
            self.ultimo_envio = ahora;
            self.rtt_tiempo = None;
            if self.t_rexmit == 0 {
                self.t_rexmit = ahora + self.rto;
            }
            n += 1;
        }
        self.reenvio_forzado = false;

        // Datos nuevos.
        if !bloqueado {
            // Primero, si toca, la sonda de MTU (va con datos nuevos).
            if self.enviar_sonda_mtu(ahora, sal) {
                n += 1;
            }
            while n < MAX_SEGMENTOS && !self.fin_enviado {
                let desde = self.snd_nxt.wrapping_sub(self.snd_una) as usize;
                let pendiente = self.env.len().saturating_sub(desde);
                if pendiente == 0 {
                    break;
                }
                let usable = i64::from(self.snd_wnd) - desde as i64;
                if usable <= 0 {
                    break;
                }
                let len = pendiente.min(mss).min(usable as usize);
                // Nagle (RFC 896) y evitación del síndrome de ventana tonta (RFC 1122 4.2.3.4).
                let todo = len == pendiente;
                let lleno = len >= mss || (self.max_snd_wnd > 0 && len as u32 >= self.max_snd_wnd / 2);
                let permitido = lleno || (todo && (self.sin_retraso || self.en_vuelo() == 0 || self.fin_pendiente));
                if !permitido {
                    break;
                }
                if !self.cupo(len) {
                    break;
                }
                self.reiniciar_si_inactiva(ahora, mss);
                let con_fin = self.fin_pendiente && todo && (usable as usize) > len;
                let datos = self.copiar_env(desde, len);
                let mut banderas = if todo { bt::PSH } else { 0 };
                if con_fin {
                    banderas |= bt::FIN;
                }
                // Tras una reducción por ECE, el primer dato nuevo lleva CWR (RFC 3168 6.1.2).
                if self.ecn_ok && self.ecn_cwr_pendiente {
                    banderas |= bt::CWR;
                    self.ecn_cwr_pendiente = false;
                }
                let seq = self.snd_nxt;
                let mut seg = self.crear_seg(ahora, seq, banderas, datos, true);
                // Solo los datos nuevos van con ECT(0) (RFC 3168 6.1.4 a 6.1.6).
                seg.ect = self.ecn_ok;
                sal.push(seg);
                self.snd_nxt = self.snd_nxt.wrapping_add(len as u32 + u32::from(con_fin));
                if mayor(self.snd_nxt, self.snd_max) {
                    self.snd_max = self.snd_nxt;
                }
                self.registro.anotar(seq, self.snd_nxt, ahora, false);
                nuevos += 1;
                if con_fin {
                    self.fin_enviado = true;
                }
                if self.en_recup && !self.por_rto {
                    self.prr_enviado += len;
                }
                if self.t_rexmit == 0 {
                    self.t_rexmit = ahora + self.rto;
                }
                if !self.ts_ok && self.rtt_tiempo.is_none() {
                    self.rtt_tiempo = Some((self.snd_nxt, ahora));
                }
                self.seg_tx += 1;
                self.ultimo_envio = ahora;
                n += 1;
            }
            // El FIN solo, cuando ya salió todo lo anterior.
            if self.fin_pendiente
                && !self.fin_enviado
                && self.snd_nxt == self.dato_fin()
                && (self.en_vuelo() == 0 || self.pipe() < self.cwnd)
            {
                let seq = self.snd_nxt;
                let seg = self.crear_seg(ahora, seq, bt::FIN, Vec::new(), true);
                sal.push(seg);
                self.snd_nxt = self.snd_nxt.wrapping_add(1);
                if mayor(self.snd_nxt, self.snd_max) {
                    self.snd_max = self.snd_nxt;
                }
                self.registro.anotar(seq, self.snd_nxt, ahora, false);
                nuevos += 1;
                self.fin_enviado = true;
                if self.t_rexmit == 0 {
                    self.t_rexmit = ahora + self.rto;
                }
                self.seg_tx += 1;
                self.ultimo_envio = ahora;
            }
        }

        // Lo nuevo que salió arma (o vuelve a armar) la sonda de cola (RFC 8985 7.2).
        if nuevos > 0 {
            self.armar_tlp(ahora);
        }
        // Si el MTU quedó por debajo del de la interfaz, se vuelve a probar más tarde.
        self.revisar_busqueda_mtu(ahora);

        // Temporizador de persistencia: hay datos esperando y el otro dice ventana cero.
        let desde = self.snd_nxt.wrapping_sub(self.snd_una) as usize;
        let pendiente = self.env.len().saturating_sub(desde);
        if pendiente > 0 && self.snd_wnd == 0 && self.snd_una == self.snd_max && !self.fin_enviado {
            if self.t_persist == 0 {
                self.persist_n = 0;
                self.t_persist = ahora + self.rto;
            }
        } else if self.snd_wnd > 0 || pendiente == 0 {
            self.t_persist = 0;
        }

        // Un ACK solo, si ningún segmento lo llevó.
        if self.ack_ahora {
            let seq = self.snd_nxt;
            let seg = self.crear_seg(ahora, seq, 0, Vec::new(), true);
            sal.push(seg);
            self.seg_tx += 1;
        }
    }

    fn segmento_rst(&self, seq: u32, ack: u32, con_ack: bool) -> SegmentoTcp {
        SegmentoTcp {
            puerto_origen: self.puerto_local,
            puerto_destino: self.puerto_remoto,
            seq,
            ack: if con_ack { ack } else { 0 },
            banderas: bt::RST | if con_ack { bt::ACK } else { 0 },
            ventana: 0,
            opciones: OpcionesTcp::default(),
            carga: Vec::new(),
            ect: false,
        }
    }

    /// El SYN (apertura activa) o el SYN-ACK (pasiva o simultánea).
    fn emitir_syn(&mut self, ahora: i64, sal: &mut Vec<SegmentoTcp>) {
        let con_ack = self.estado == Estado::SynRecibido;
        let mut opc = OpcionesTcp { mss: Some(self.mss_local.min(65535) as u16), ..OpcionesTcp::default() };
        if self.ofrece_ws {
            opc.escala = Some(self.rcv_ws);
        }
        opc.sack_permitido = self.ofrece_sack;
        if self.ofrece_ts {
            opc.marca = Some((self.ts_ahora(ahora), if con_ack { self.ts_recent } else { 0 }));
        }
        let ventana = (self.ventana_libre() as u32).min(65535);
        if con_ack {
            self.ult_ack_env = self.rcv_nxt;
            self.rcv_adv = self.rcv_nxt.wrapping_add(ventana);
        }
        let banderas = bt::SYN | if con_ack { bt::ACK } else { 0 } | self.ecn_banderas_syn(con_ack);
        sal.push(SegmentoTcp {
            puerto_origen: self.puerto_local,
            puerto_destino: self.puerto_remoto,
            seq: self.iss,
            ack: if con_ack { self.rcv_nxt } else { 0 },
            banderas,
            ventana: ventana as u16,
            opciones: opc,
            carga: Vec::new(),
            ect: false,
        });
        self.snd_nxt = self.iss.wrapping_add(1);
        self.snd_max = maximo(self.snd_max, self.snd_nxt);
        self.syn_pendiente = false;
        self.t_rexmit = ahora + self.rto;
        self.seg_tx += 1;
        self.ultimo_envio = ahora;
    }

    /// Arma un segmento con el ACK, la ventana, la marca de tiempo y, si
    /// caben, los bloques SACK que haga falta mandar.
    pub(super) fn crear_seg(&mut self, ahora: i64, seq: u32, banderas: u8, carga: Vec<u8>, con_sack: bool) -> SegmentoTcp {
        let mut opc = OpcionesTcp::default();
        if self.ts_ok {
            opc.marca = Some((self.ts_ahora(ahora), self.ts_recent));
        }
        let necesita_sack = self.sack_ok && (self.dsack.is_some() || !self.ooo.vacio());
        let mut incluidos = 0usize;
        if necesita_sack && con_sack {
            let max_bloques = if self.ts_ok { 3 } else { 4 };
            let mut bloques: Vec<(u32, u32)> = Vec::new();
            if let Some(d) = self.dsack {
                bloques.push(d);
            }
            for b in self.ooo.bloques(max_bloques) {
                if bloques.len() < max_bloques {
                    bloques.push(b);
                }
            }
            let tope = self.mss_base();
            while !bloques.is_empty() && carga.len() + largo_opciones_tcp(self.ts_ok, bloques.len()) > tope {
                bloques.pop();
            }
            for (k, b) in bloques.iter().enumerate() {
                opc.sack[k] = *b;
            }
            opc.n_sack = bloques.len() as u8;
            incluidos = bloques.len();
            if incluidos > 0 {
                self.dsack = None;
            }
        }
        let ventana = self.ventana_anunciada();
        self.ult_ack_env = self.rcv_nxt;
        if !necesita_sack || incluidos > 0 {
            self.ack_ahora = false;
            self.ack_pend = false;
            self.t_ack = 0;
            self.segs_sin_ack = 0;
        }
        // Eco de un CE recibido (RFC 3168 6.1.3): todos los ACK llevan ECE hasta el CWR.
        let ece = if self.ecn_ok && self.ecn_eco { bt::ECE } else { 0 };
        SegmentoTcp {
            puerto_origen: self.puerto_local,
            puerto_destino: self.puerto_remoto,
            seq,
            ack: self.rcv_nxt,
            banderas: banderas | bt::ACK | ece,
            ventana,
            opciones: opc,
            carga,
            ect: false,
        }
    }

    /// La ventana que se anuncia (ya dividida por la escala): nunca menos de lo
    /// prometido antes y sin aumentos menores que un segmento (evitación del
    /// síndrome de ventana tonta del receptor, RFC 1122 4.2.3.3).
    fn ventana_anunciada(&mut self) -> u16 {
        let libre = self.ventana_libre() as u32;
        let prometido = if mayor(self.rcv_adv, self.rcv_nxt) { self.rcv_adv.wrapping_sub(self.rcv_nxt) } else { 0 };
        let umbral = self.mss_otro.min(self.mss_local).min(self.cap_rec / 2) as u32;
        let w = if libre >= prometido.saturating_add(umbral) { libre } else { prometido.min(libre) };
        let escalada = (w >> self.rcv_ws).min(65535);
        let w = escalada << self.rcv_ws;
        let borde = self.rcv_nxt.wrapping_add(w);
        if mayor(borde, self.rcv_adv) {
            self.rcv_adv = borde;
        }
        escalada as u16
    }

    /// Después de estar sin enviar más de un RTO la ventana vuelve a la inicial (RFC 7661).
    pub(super) fn reiniciar_si_inactiva(&mut self, ahora: i64, mss: usize) {
        if self.en_vuelo() == 0 && self.ultimo_envio != 0 && ahora - self.ultimo_envio > self.rto {
            self.cwnd = self.cwnd.min(congestion::ventana_inicial(mss));
            self.cc.reiniciar_epoca();
        }
    }

    /// Copia `len` bytes del búfer de envío desde `desde` (que cuenta desde `snd_una`).
    pub(super) fn copiar_env(&self, desde: usize, len: usize) -> Vec<u8> {
        let len = len.min(self.env.len().saturating_sub(desde));
        let mut v = Vec::with_capacity(len);
        let (a, b) = self.env.as_slices();
        if desde < a.len() {
            let fin = (desde + len).min(a.len());
            v.extend_from_slice(&a[desde..fin]);
            let resto = len - (fin - desde);
            if resto > 0 {
                v.extend_from_slice(&b[..resto]);
            }
        } else {
            let o = desde - a.len();
            v.extend_from_slice(&b[o..o + len]);
        }
        v
    }

    // --- Recuperación de pérdidas -------------------------------------------------------------

    /// Bytes que se consideran en la red (RFC 6675 `pipe`): lo enviado y no
    /// confirmado, menos lo confirmado por SACK y lo que se da por perdido
    /// (lo retransmitido vuelve a contar: en el registro deja de estar perdido).
    pub(super) fn pipe(&self) -> usize {
        self.en_vuelo().saturating_sub(self.registro.sacados() as usize).saturating_sub(self.registro.perdidos() as usize)
    }

    /// Cuántos bytes más puede mandar la recuperación rápida (PRR, RFC 6937).
    fn prr_cupo(&self) -> i64 {
        let mss = self.mss_datos() as i64;
        let pipe = self.pipe() as i64;
        let ssth = self.ssthresh.min(1 << 40) as i64;
        let entregado = self.prr_entregado as i64;
        let enviado = self.prr_enviado as i64;
        if pipe > ssth {
            (entregado * ssth + self.recover_fs as i64 - 1) / self.recover_fs.max(1) as i64 - enviado
        } else {
            let limite = (entregado - enviado).max(0) + mss;
            (ssth - pipe).min(limite)
        }
    }

    /// ¿La congestión deja mandar `len` bytes más?
    pub(super) fn cupo(&self, len: usize) -> bool {
        if self.en_recup && !self.por_rto {
            return self.prr_cupo() > 0;
        }
        // Transmisión limitada (RFC 3042): con uno o dos ACK repetidos se puede mandar un poco más.
        let extra = if !self.en_recup && (1..=2).contains(&self.dupacks) { self.dupacks as usize * self.mss_datos() } else { 0 };
        self.pipe() + len <= self.cwnd + extra
    }
}
