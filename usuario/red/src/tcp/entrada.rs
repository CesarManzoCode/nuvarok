//! Lo que hace una conexión con cada segmento que le llega (RFC 9293 3.10.7.4
//! con las correcciones de RFC 5961 y las marcas de tiempo de RFC 7323).
//!
//! Orden de las comprobaciones, igual que en el RFC: PAWS, aceptabilidad del
//! número de secuencia, RST, SYN, ECN, ACK, datos y FIN. Todo lo que no cumple se
//! descarta sin cambiar el estado; lo dudoso (RST dentro de la ventana pero
//! no exacto, SYN en una conexión abierta, ACK fuera de rango) se contesta con
//! un «ACK de desafío» (`desafio`), que el servicio limita en cantidad.
//!
//! Con cada ACK, en este orden: los bloques SACK (que marcan el registro y el
//! marcador), la ventana, el ACK acumulado o repetido (RTT, congestión, PRR y
//! NewReno), la reacción a ECE (`ecn.rs`), la sonda de cola que estaba en el
//! aire (`rack.rs`), la sonda de MTU (`sondeo_mtu.rs`) y, al final, la
//! detección de pérdidas: la regla de los SACK de RFC 6675 y RACK. Si algo que
//! no es la sonda de MTU quedó perdido, empieza la recuperación rápida.

use super::*;
use crate::trama::Tcp;
use marcador::{maximo, mayor_igual, menor_igual, minimo};

/// Techo de la ventana de congestión (bytes).
const CWND_MAXIMA: usize = 1 << 28;

impl Tcb {
    /// Procesa un segmento que llegó para esta conexión (sin saber nada de ECN
    /// en la cabecera IP: como si llegara «no ECT»).
    pub fn entrada(&mut self, s: &Tcp<'_>, ahora: i64) {
        self.entrada_con_ecn(s, ahora, ecn::NO_ECT);
    }

    /// Procesa un segmento que llegó para esta conexión; `ecn_ip` son los dos
    /// bits ECN de su cabecera IP (0 no ECT, 1 ECT(1), 2 ECT(0), 3 CE).
    pub fn entrada_con_ecn(&mut self, s: &Tcp<'_>, ahora: i64, ecn_ip: u8) {
        self.seg_rx += 1;
        if self.estado == Estado::Cerrada {
            return;
        }
        // Cualquier cosa que llegue es señal de vida: el keepalive vuelve a empezar.
        if self.t_keep != 0 {
            self.armar_keepalive(ahora);
        }
        if self.estado == Estado::SynEnviado {
            self.entrada_syn_enviado(s, ahora);
            return;
        }
        let rst = s.banderas & bt::RST != 0;
        let syn = s.banderas & bt::SYN != 0;
        let ack = s.banderas & bt::ACK != 0;
        let fin = s.banderas & bt::FIN != 0;

        // PAWS (RFC 7323 5): un segmento con una marca más vieja que la última es
        // un rezagado de la red; sin marca en una conexión que las usa, se tira.
        if self.ts_ok && !rst {
            match s.opciones.marca {
                Some((val, _)) => {
                    if menor(val, self.ts_recent) {
                        self.ack_ahora = true;
                        return;
                    }
                }
                None => return,
            }
        }

        // ¿Cae en la ventana? (RFC 9293 3.10.7.4, primera comprobación.)
        let largo = s.carga.len() as u32 + u32::from(syn) + u32::from(fin);
        let ventana = self.ventana_libre() as u32;
        let nxt = self.rcv_nxt;
        let fin_ventana = nxt.wrapping_add(ventana);
        let en_ventana = |x: u32| mayor_igual(x, nxt) && menor(x, fin_ventana);
        let aceptable = if largo == 0 {
            if ventana == 0 { s.seq == nxt } else { en_ventana(s.seq) }
        } else if ventana == 0 {
            false
        } else {
            en_ventana(s.seq) || en_ventana(s.seq.wrapping_add(largo - 1))
        };
        if !aceptable {
            if !rst {
                // Un duplicado completo se avisa por D-SACK (RFC 2883).
                let fin_seg = s.seq.wrapping_add(s.carga.len() as u32);
                if self.sack_ok && !s.carga.is_empty() && menor_igual(fin_seg, nxt) {
                    self.dsack = Some((s.seq, fin_seg));
                }
                if self.estado == Estado::EsperaTiempo && fin {
                    self.t_fin = ahora + 2 * MSL;
                }
                // Con límite de frecuencia: si no, un atacante con direcciones
                // falsas haría de esta conexión un reflector.
                if ahora - self.ult_ack_invalido >= 10 * MS || self.estado == Estado::EsperaTiempo {
                    self.ult_ack_invalido = ahora;
                    self.ack_ahora = true;
                }
            }
            return;
        }

        // Marca de tiempo del otro (RFC 7323 4.3).
        if let Some((val, _)) = s.opciones.marca {
            if self.ts_ok && menor_igual(s.seq, self.ult_ack_env) && mayor_igual(val, self.ts_recent) {
                self.ts_recent = val;
            }
        }

        // RST (RFC 5961 3.2): vale solo si cae en el número exacto.
        if rst {
            if s.seq == nxt {
                if self.estado != Estado::EsperaTiempo {
                    self.fallar(motivo::CONEXION_REINICIADA, ev::RESET);
                }
            } else if self.estado != Estado::EsperaTiempo {
                self.desafio = true;
            }
            return;
        }

        // SYN dentro de la ventana (RFC 5961 4.2).
        if syn {
            if self.estado == Estado::SynRecibido && s.seq == self.irs {
                // Es el SYN que se retransmitió porque no llegó nuestro SYN-ACK.
                self.syn_pendiente = true;
            } else {
                self.desafio = true;
            }
            return;
        }

        // ECN del lado que recibe (RFC 3168 6.1.3): CWR apaga el eco, CE lo prende.
        self.ecn_recibido(s.banderas, ecn_ip);

        if !ack {
            return;
        }
        if self.estado == Estado::SynRecibido {
            if mayor(s.ack, self.snd_una) && menor_igual(s.ack, self.snd_nxt) {
                self.snd_una = s.ack;
                self.snd_wnd = u32::from(s.ventana) << self.snd_ws;
                self.max_snd_wnd = self.max_snd_wnd.max(self.snd_wnd);
                self.snd_wl1 = s.seq;
                self.snd_wl2 = s.ack;
                if self.retrans == 0 && self.t_syn != 0 {
                    let r = ahora - self.t_syn;
                    self.actualizar_rtt(r);
                }
                self.estado = Estado::Establecida;
                self.eventos |= ev::ESTABLECIDA;
                self.t_rexmit = 0;
                self.retrans = 0;
                self.syn_pendiente = false;
                self.rapidos = 16;
                self.armar_keepalive(ahora);
            } else {
                // Un ACK que no es de nuestro SYN-ACK: se reinicia (RFC 9293).
                self.rst_pendiente = Some((s.ack, 0, false));
                return;
            }
        } else if !self.procesar_ack(s, ahora) {
            return;
        }

        match self.estado {
            Estado::Establecida | Estado::FinEspera1 | Estado::FinEspera2 => self.procesar_datos(s, ahora),
            _ => {}
        }
    }

    /// El segmento que llega a una conexión que acaba de mandar su SYN.
    fn entrada_syn_enviado(&mut self, s: &Tcp<'_>, ahora: i64) {
        let rst = s.banderas & bt::RST != 0;
        let syn = s.banderas & bt::SYN != 0;
        let ack = s.banderas & bt::ACK != 0;
        if ack && (menor_igual(s.ack, self.iss) || mayor(s.ack, self.snd_nxt)) {
            // Confirma algo que nunca mandamos: se reinicia al otro (RFC 9293).
            if !rst {
                self.rst_pendiente = Some((s.ack, 0, false));
            }
            return;
        }
        if rst {
            if ack {
                self.fallar(motivo::CONEXION_RECHAZADA, ev::ERROR);
            }
            return;
        }
        if !syn {
            return;
        }
        self.irs = s.seq;
        self.rcv_nxt = s.seq.wrapping_add(1);
        self.negociar(&s.opciones, ahora);
        self.snd_wnd = u32::from(s.ventana);
        self.max_snd_wnd = self.max_snd_wnd.max(self.snd_wnd);
        self.snd_wl1 = s.seq;
        if ack {
            self.snd_wl2 = s.ack;
            self.snd_una = s.ack;
            if self.mayor_que_nxt() {
                self.snd_nxt = self.snd_una;
            }
            self.rack_fack = self.snd_una;
            self.recover = self.iss;
            // Primera muestra de RTT: del SYN a su SYN-ACK (si no se retransmitió).
            if self.retrans == 0 && self.t_syn != 0 {
                let r = match s.opciones.marca {
                    Some((_, eco)) if eco != 0 && self.ts_ok => {
                        let d = self.ts_ahora(ahora).wrapping_sub(eco);
                        if d < 60_000 { i64::from(d) * MS } else { ahora - self.t_syn }
                    }
                    _ => ahora - self.t_syn,
                };
                self.actualizar_rtt(r);
            } else {
                self.rto = self.rto.max(3 * SEG);
            }
            self.ecn_negociar_activo(s.banderas);
            self.estado = Estado::Establecida;
            self.eventos |= ev::ESTABLECIDA;
            self.syn_pendiente = false;
            self.retrans = 0;
            self.t_rexmit = 0;
            self.ack_ahora = true;
            self.rapidos = 16;
            self.armar_keepalive(ahora);
        } else {
            // Apertura simultánea: los dos mandaron SYN. Se pasa a SYN recibido
            // y se manda SYN-ACK (sin ECN: ninguno de los dos SYN es respuesta del otro).
            self.ecn_ok = false;
            self.estado = Estado::SynRecibido;
            self.syn_pendiente = true;
        }
    }

    fn mayor_que_nxt(&self) -> bool {
        mayor(self.snd_una, self.snd_nxt)
    }

    /// Las marcas SACK de un ACK, ya apuntadas en el marcador y en el registro
    /// (lo que se marca por primera vez queda en `entregados`, para RACK).
    /// Devuelve cuántos bytes se marcaban de nuevo y el bloque D-SACK, si el
    /// primero lo era.
    fn leer_sack(&mut self, s: &Tcp<'_>, ack: u32) -> (u32, Option<(u32, u32)>) {
        let una = if mayor(ack, self.snd_una) { ack } else { self.snd_una };
        let mut nuevos = 0u32;
        let mut dsack = None;
        let mut entregados = core::mem::take(&mut self.entregados);
        let n = usize::from(s.opciones.n_sack);
        for k in 0..n {
            let (ini, fin) = s.opciones.sack[k];
            if !menor(ini, fin) {
                continue;
            }
            // D-SACK (RFC 2883): un bloque que ya estaba confirmado, o que cae dentro del siguiente.
            if menor_igual(fin, ack) {
                if k == 0 {
                    dsack = Some((ini, fin));
                }
                continue;
            }
            if k == 0 && n > 1 {
                let (i2, f2) = s.opciones.sack[1];
                if menor_igual(i2, ini) && menor_igual(fin, f2) {
                    dsack = Some((ini, fin));
                    continue;
                }
            }
            nuevos = nuevos.wrapping_add(self.marcador.agregar(ini, fin, una, self.snd_max));
            if !mayor(fin, self.snd_max) {
                self.registro.marcar_sacado(maximo(ini, una), fin, &mut entregados);
            }
        }
        self.entregados = entregados;
        (nuevos, dsack)
    }

    /// El ACK de un segmento en una conexión sincronizada. `false` si el
    /// segmento no sigue (ACK inválido).
    fn procesar_ack(&mut self, s: &Tcp<'_>, ahora: i64) -> bool {
        let ack = s.ack;
        // Confirma algo que no se ha enviado: se contesta con un ACK y se descarta (RFC 9293).
        if mayor(ack, self.snd_max) {
            self.ack_ahora = true;
            return false;
        }
        // RFC 5961 5.2: un ACK más viejo que la mayor ventana que se ha visto no puede ser legítimo.
        if menor(ack, self.snd_una.wrapping_sub(self.max_snd_wnd.max(1))) {
            self.desafio = true;
            return false;
        }
        self.entregados.clear();
        let (sacados, dsack) = if self.sack_ok && s.opciones.n_sack > 0 { self.leer_sack(s, ack) } else { (0, None) };
        let ventana = u32::from(s.ventana) << self.snd_ws;
        let nuevo = mayor(ack, self.snd_una);
        let basico = !nuevo
            && ack == self.snd_una
            && s.carga.is_empty()
            && s.banderas & (bt::SYN | bt::FIN) == 0
            && self.snd_una != self.snd_max;
        let repetido = basico && (ventana == self.snd_wnd || sacados > 0);
        // Actualización de la ventana (RFC 9293 3.10.7.4).
        if mayor_igual(ack, self.snd_una) && (menor(self.snd_wl1, s.seq) || (self.snd_wl1 == s.seq && menor_igual(self.snd_wl2, ack))) {
            self.snd_wnd = ventana;
            self.snd_wl1 = s.seq;
            self.snd_wl2 = ack;
            self.max_snd_wnd = self.max_snd_wnd.max(ventana);
            if ventana > 0 {
                self.t_persist = 0;
                self.persist_n = 0;
            }
        }
        if nuevo {
            self.ack_nuevo(s, ack, sacados, ahora);
        } else if repetido {
            self.ack_repetido(sacados, ahora);
        } else if sacados > 0 {
            self.tras_sack(sacados);
        }
        // ECE: el camino está congestionado (RFC 3168 6.1.2).
        if s.banderas & bt::ECE != 0 {
            self.reaccionar_ece();
        }
        // La sonda de cola que estaba en el aire (RFC 8985 7.4).
        self.tlp_procesar_ack(ack, dsack, !nuevo && s.opciones.n_sack == 0);
        // ¿Llegó la sonda de MTU? (RFC 4821 7.6.1.)
        self.revisar_sonda();
        // ¿Qué se da por perdido ahora? (RFC 6675 y RACK.)
        let tsecr = if self.ts_ok { s.opciones.marca.map(|m| m.1) } else { None };
        let congestion = self.detectar_perdidas(tsecr, dsack.is_some(), ahora);
        if congestion && !self.en_recup && self.snd_una != self.snd_max {
            self.entrar_recuperacion(ahora);
        }
        true
    }

    /// El ACK acumulado avanzó.
    fn ack_nuevo(&mut self, s: &Tcp<'_>, ack: u32, sacados: u32, ahora: i64) {
        let mss = self.mss_datos();
        let total = ack.wrapping_sub(self.snd_una) as usize;
        let datos = total.min(self.env.len());
        let fin_confirmado = self.fin_enviado && total > self.env.len();
        let vuelo_antes = self.en_vuelo();
        self.env.drain(..datos);
        if self.env.is_empty() {
            self.env.shrink_to(CAPACIDAD_EN_REPOSO);
        }
        self.bytes_tx += datos as u64;
        self.snd_una = ack;
        if mayor(self.snd_una, self.snd_nxt) {
            self.snd_nxt = self.snd_una;
        }
        self.marcador.avanzar(ack);
        let mut entregados = core::mem::take(&mut self.entregados);
        self.registro.avanzar(ack, &mut entregados);
        self.entregados = entregados;
        if datos > 0 {
            self.eventos |= ev::ESPACIO;
        }
        // RTT (regla de Karn: sin marcas de tiempo solo cuenta lo que no se retransmitió).
        let muestra = self.muestra_rtt(s, ack, ahora);
        if let Some(m) = muestra {
            self.actualizar_rtt(m);
        } else {
            self.recalcular_rto();
        }
        self.retrans = 0;
        self.dupacks = 0;
        if fin_confirmado {
            self.fin_ack = true;
        }
        let entregado = datos + sacados as usize;
        if self.en_recup {
            if mayor_igual(ack, self.recover) {
                self.salir_recuperacion();
            } else if !self.por_rto {
                self.prr_entregado += entregado;
                if !self.sack_ok {
                    // NewReno (RFC 6582): un ACK parcial dice que el siguiente segmento también se perdió.
                    let fin = minimo(self.snd_max, ack.wrapping_add(mss as u32));
                    self.marcar_perdido(ack, fin, true);
                }
            } else {
                self.crecer(entregado, vuelo_antes, muestra, ahora);
            }
        } else {
            self.crecer(entregado, vuelo_antes, muestra, ahora);
        }
        // Temporizador de retransmisión: se reinicia mientras haya algo sin confirmar.
        self.t_rexmit = if self.snd_una == self.snd_max { 0 } else { ahora + self.rto };
        if self.snd_una == self.snd_max {
            self.rtt_tiempo = None;
        }
        // Un ACK que confirma datos nuevos arma (o vuelve a armar) la sonda de cola (RFC 8985 7.2).
        self.armar_tlp(ahora);
        self.tras_ack_de_fin(ahora);
    }

    /// Un ACK repetido (RFC 5681 2 y RFC 6675).
    fn ack_repetido(&mut self, sacados: u32, ahora: i64) {
        self.dupacks = self.dupacks.saturating_add(1);
        let mss = self.mss_datos();
        if self.en_recup && !self.por_rto {
            self.prr_entregado += if self.sack_ok { sacados as usize } else { mss };
        } else if !self.en_recup && !self.sack_ok && self.dupacks >= 3 && mayor(self.snd_una, self.recover) {
            let fin = minimo(self.snd_max, self.snd_una.wrapping_add(mss as u32));
            if self.marcar_perdido(self.snd_una, fin, true) {
                self.entrar_recuperacion(ahora);
            }
        }
    }

    /// Un ACK con SACK nuevo que no es repetido (la ventana cambió o trae datos).
    fn tras_sack(&mut self, sacados: u32) {
        if self.en_recup && !self.por_rto {
            self.prr_entregado += sacados as usize;
        }
    }

    /// Una muestra de RTT del ACK, si la hay.
    fn muestra_rtt(&mut self, s: &Tcp<'_>, ack: u32, ahora: i64) -> Option<i64> {
        if self.ts_ok {
            if let Some((_, eco)) = s.opciones.marca {
                if eco != 0 {
                    let d = self.ts_ahora(ahora).wrapping_sub(eco);
                    if d < 60_000 {
                        return Some(i64::from(d) * MS);
                    }
                }
            }
            return None;
        }
        if let Some((fin_seq, t)) = self.rtt_tiempo {
            if mayor_igual(ack, fin_seq) {
                self.rtt_tiempo = None;
                return Some(ahora - t);
            }
        }
        None
    }

    /// Crecimiento de la ventana de congestión con lo confirmado (solo si se usa, RFC 7661).
    fn crecer(&mut self, entregado: usize, vuelo_antes: usize, muestra: Option<i64>, ahora: i64) {
        if entregado == 0 {
            return;
        }
        let mss = self.mss_datos();
        let limitada = if self.cwnd < self.ssthresh {
            vuelo_antes * 2 >= self.cwnd
        } else {
            vuelo_antes + 2 * mss >= self.cwnd
        };
        if !limitada {
            return;
        }
        let a = congestion::Ack { bytes: entregado, rtt: muestra, ahora, una: self.snd_una, siguiente: self.snd_nxt, mss };
        self.cc.al_confirmar(&mut self.cwnd, &mut self.ssthresh, &a);
        self.cwnd = self.cwnd.min(CWND_MAXIMA);
    }

    /// ¿Lo que termina en `fin_hueco` ya se da por perdido? (RFC 6675 IsLost:
    /// tres bloques SACK por encima, o **más** de 2 segmentos de datos
    /// marcados por encima: con segmentos enteros, tres.)
    pub(super) fn perdido_por_sack(&self, fin_hueco: u32) -> bool {
        let (bytes, bloques) = self.marcador.desde(fin_hueco);
        bytes as usize > 2 * self.mss_datos() || bloques >= 3
    }

    /// Empieza una recuperación rápida (tres ACK repetidos, SACK o RACK).
    pub(super) fn entrar_recuperacion(&mut self, ahora: i64) {
        let mss = self.mss_datos();
        // Una sola reducción por ventana (RFC 3168 6.1.2, RFC 5681 4.3): si ECE
        // o una sonda de cola ya la redujeron, la recuperación usa ese umbral.
        if !self.ventana_ya_reducida() {
            self.ssthresh = self.cc.al_perder(self.cwnd, mss);
        }
        self.reducida_hasta = Some(self.snd_max);
        self.recover = self.snd_max;
        self.en_recup = true;
        self.por_rto = false;
        self.prr_entregado = 0;
        self.prr_enviado = 0;
        self.recover_fs = self.en_vuelo().max(1);
        self.recuperaciones += 1;
        self.rtt_tiempo = None;
        self.t_rexmit = ahora + self.rto;
        // La sonda de cola ya no hace falta: la recuperación se encarga.
        self.t_tlp = 0;
        self.tlp_pendiente = false;
        self.tlp_fin = None;
    }

    /// Termina la recuperación: un ACK confirmó todo lo que había en vuelo al empezar.
    fn salir_recuperacion(&mut self) {
        if !self.por_rto {
            // RFC 6937: al salir, la ventana es la que se fijó al entrar.
            self.cwnd = self.ssthresh.max(2 * self.mss_datos());
        }
        self.en_recup = false;
        self.por_rto = false;
        self.dupacks = 0;
        self.cc.reiniciar_epoca();
        self.rack_fin_de_recuperacion();
    }

    /// Si nuestro FIN quedó confirmado, el estado avanza.
    fn tras_ack_de_fin(&mut self, ahora: i64) {
        if !self.fin_ack {
            return;
        }
        match self.estado {
            Estado::FinEspera1 => {
                self.estado = Estado::FinEspera2;
                if self.huerfana {
                    self.t_fin = ahora + FIN_ESPERA2;
                }
            }
            Estado::Cerrando => self.entrar_espera_tiempo(ahora),
            Estado::UltimoAck => {
                self.estado = Estado::Cerrada;
                self.eventos |= ev::CERRADA;
                self.apagar_temporizadores();
            }
            _ => {}
        }
    }

    // --- Datos y FIN ------------------------------------------------------------------------

    /// Agrega a lo recibido (sin tocar `rcv_nxt`).
    fn agregar_rec(&mut self, datos: &[u8]) {
        if datos.is_empty() {
            return;
        }
        self.bytes_rx += datos.len() as u64;
        if self.lectura_cerrada {
            return;
        }
        self.rec.extend(datos);
        self.eventos |= ev::DATOS;
    }

    /// El texto del segmento y el FIN.
    fn procesar_datos(&mut self, s: &Tcp<'_>, ahora: i64) {
        let mut fin = s.banderas & bt::FIN != 0;
        if s.carga.is_empty() && !fin {
            return;
        }
        if self.fin_recibido {
            return;
        }
        let mut seq = s.seq;
        let mut datos: &[u8] = s.carga;
        // Lo que ya se recibió antes se recorta.
        if menor(seq, self.rcv_nxt) {
            let sobra = self.rcv_nxt.wrapping_sub(seq) as usize;
            if sobra < datos.len() {
                datos = &datos[sobra..];
                seq = self.rcv_nxt;
            } else if sobra == datos.len() && fin {
                datos = &[];
                seq = self.rcv_nxt;
            } else {
                if self.sack_ok && !datos.is_empty() {
                    self.dsack = Some((s.seq, s.seq.wrapping_add(datos.len() as u32)));
                }
                self.ack_ahora = true;
                return;
            }
        }
        // Lo que no cabe en la ventana se recorta (y con ello se pierde el FIN).
        let fin_ventana = self.rcv_nxt.wrapping_add(self.ventana_libre() as u32);
        if mayor(seq.wrapping_add(datos.len() as u32), fin_ventana) {
            let cabe = (fin_ventana.wrapping_sub(seq) as usize).min(datos.len());
            datos = &datos[..cabe];
            fin = false;
        }
        // Datos que llegan a una conexión que la aplicación ya cerró: se reinicia (RFC 1122 4.2.2.13).
        if self.huerfana && !datos.is_empty() && matches!(self.estado, Estado::FinEspera1 | Estado::FinEspera2) {
            self.abortar();
            return;
        }
        let fin_seq = seq.wrapping_add(datos.len() as u32);
        if seq == self.rcv_nxt {
            if !datos.is_empty() {
                self.agregar_rec(datos);
                self.rcv_nxt = fin_seq;
            }
            let mut llenado = false;
            if !self.ooo.vacio() {
                let extra = self.ooo.sacar_contiguo(&mut self.rcv_nxt);
                if !extra.is_empty() {
                    llenado = true;
                    self.agregar_rec(&extra);
                }
            }
            if fin {
                if fin_seq == self.rcv_nxt {
                    self.fin_llegado(ahora);
                } else {
                    self.fin_adelantado = Some(fin_seq);
                }
            } else if let Some(fs) = self.fin_adelantado {
                if fs == self.rcv_nxt {
                    self.fin_llegado(ahora);
                }
            }
            if llenado || !self.ooo.vacio() {
                self.ack_ahora = true;
            } else if !datos.is_empty() {
                self.programar_ack(ahora);
            }
        } else {
            // Adelantado: se guarda y se avisa de lo que falta.
            if !datos.is_empty() {
                self.ooo.insertar(seq, datos);
            }
            if fin {
                self.fin_adelantado = Some(fin_seq);
            }
            self.ack_ahora = true;
        }
    }

    /// ACK retrasado: inmediato al empezar, cada dos segmentos o a los 40 ms.
    fn programar_ack(&mut self, ahora: i64) {
        self.ack_pend = true;
        self.segs_sin_ack += 1;
        if self.rapidos > 0 {
            self.rapidos -= 1;
            self.ack_ahora = true;
        } else if self.segs_sin_ack >= 2 {
            self.ack_ahora = true;
        } else if self.t_ack == 0 {
            self.t_ack = ahora + ACK_RETRASADO;
        }
    }

    /// Llegó el FIN del otro lado y ya están todos sus datos.
    fn fin_llegado(&mut self, ahora: i64) {
        self.rcv_nxt = self.rcv_nxt.wrapping_add(1);
        self.fin_recibido = true;
        self.fin_adelantado = None;
        self.eventos |= ev::FIN;
        self.ack_ahora = true;
        match self.estado {
            Estado::Establecida => self.estado = Estado::EsperaCierre,
            Estado::FinEspera1 => {
                if self.fin_ack {
                    self.entrar_espera_tiempo(ahora);
                } else {
                    self.estado = Estado::Cerrando;
                }
            }
            Estado::FinEspera2 => self.entrar_espera_tiempo(ahora),
            _ => {}
        }
    }
}
