//! Notificación explícita de congestión, ECN (RFC 3168, en su forma clásica
//! de un bit por RTT).
//!
//! Un router con la cola llena, en vez de tirar un paquete que dice «ECT»
//! (capaz de ECN), le cambia los dos bits ECN de la cabecera IP a **CE**
//! («congestión experimentada»). El que recibe se lo cuenta al que envía con
//! la bandera **ECE** de TCP, y el que envía reduce su ventana como si hubiera
//! perdido un paquete, pero sin perderlo ni retransmitirlo, y avisa con **CWR**
//! que ya redujo.
//!
//! # Negociación (RFC 3168 6.1.1)
//! - El que abre (`Parametros.ecn`) manda el SYN con ECE y CWR («SYN que pide
//!   ECN»). Si ese SYN no tiene respuesta, los reintentos van sin ECN (6.1.1.1:
//!   hay cortafuegos que tiran los SYN con esas banderas).
//! - El que escucha, si también quiere ECN y el SYN lo pidió, contesta con un
//!   SYN-ACK con ECE y sin CWR (`negociar_ecn_pasivo`, que el servicio llama
//!   justo después de `abrir_pasivo`).
//! - Hay ECN si el SYN pidió y el SYN-ACK traía ECE sin CWR (un SYN-ACK con las
//!   dos es un intermediario que refleja las banderas, y no vale).
//! - Una conexión nacida de una cookie de SYN o de una apertura simultánea va
//!   sin ECN.
//!
//! # Envío
//! Solo los **segmentos con datos nuevos** llevan ECT(0) (`SegmentoTcp.ect`;
//! el servicio pone los bits en la cabecera IP). Nunca el SYN ni el SYN-ACK, ni
//! los ACK puros (6.1.4), ni las retransmisiones (6.1.5), ni las sondas de
//! ventana, de keepalive, de cola (TLP) o de MTU (6.1.6: una sonda no debe
//! poder perderse por una marca que no se va a ver).
//!
//! # Recepción
//! Un segmento aceptado que llegó con CE prende el eco: desde ahí todos los
//! ACK llevan ECE (6.1.3) hasta que llegue un segmento con CWR. El ACK sale
//! enseguida, para que la noticia no espere al ACK retrasado.
//!
//! # Reacción al ECE
//! Un ACK con ECE reduce la ventana con el mismo algoritmo que una pérdida
//! (CUBIC: `ssthresh = 0,7·cwnd`, `cwnd = ssthresh`), **una sola vez por
//! ventana**: hasta que se confirma lo que estaba en vuelo al reducir, los ECE
//! siguientes no cuentan (6.1.2). Tampoco cuentan durante una recuperación de
//! pérdidas ya empezada: esa recuperación ya redujo la ventana. El primer
//! segmento de datos nuevos que sale después lleva CWR.

use super::*;

/// Los dos bits ECN de la cabecera IP (RFC 3168 5): 0 no ECT, 1 ECT(1),
/// 2 ECT(0), 3 CE. Aquí solo importan «no ECT» y CE.
pub const NO_ECT: u8 = 0;
pub const CE: u8 = 3;

impl Tcb {
    /// El servicio la llama justo después de `abrir_pasivo`, con las banderas
    /// del SYN que llegó: si el SYN pidió ECN (ECE y CWR) y esta conexión lo
    /// quiere (`Parametros.ecn`), el SYN-ACK lo acepta con ECE.
    pub fn negociar_ecn_pasivo(&mut self, syn_banderas: u8) {
        let pide = syn_banderas & (bt::ECE | bt::CWR) == (bt::ECE | bt::CWR);
        self.ecn_ok = self.estado == Estado::SynRecibido && self.ecn_pedir && pide;
    }

    /// Las banderas de ECN del SYN o del SYN-ACK que sale.
    pub(super) fn ecn_banderas_syn(&mut self, con_ack: bool) -> u8 {
        if con_ack {
            if self.ecn_ok { bt::ECE } else { 0 }
        } else {
            // Solo el primer SYN pide ECN; los reintentos van sin él.
            self.ecn_en_syn = self.ecn_pedir && self.retrans == 0;
            if self.ecn_en_syn { bt::ECE | bt::CWR } else { 0 }
        }
    }

    /// Llegó el SYN-ACK de nuestro SYN: ¿quedó negociado ECN?
    pub(super) fn ecn_negociar_activo(&mut self, banderas: u8) {
        self.ecn_ok = self.ecn_en_syn && banderas & (bt::ECE | bt::CWR) == bt::ECE;
    }

    /// Un segmento aceptado: CWR apaga el eco; CE (en la cabecera IP) lo prende.
    pub(super) fn ecn_recibido(&mut self, banderas: u8, ecn_ip: u8) {
        if !self.ecn_ok {
            return;
        }
        if banderas & bt::CWR != 0 {
            self.ecn_eco = false;
        }
        if ecn_ip & 3 == CE {
            if !self.ecn_eco {
                // La noticia sale en el próximo ACK, sin esperar al retrasado.
                self.ack_ahora = true;
            }
            self.ecn_eco = true;
        }
    }

    /// ¿Ya hubo una reducción de la ventana que vale para lo que está en vuelo?
    pub(super) fn ventana_ya_reducida(&self) -> bool {
        self.reducida_hasta.is_some_and(|h| !mayor(self.snd_una, h))
    }

    /// Reduce la ventana como una pérdida, sin retransmitir nada (ECE o una
    /// sonda de cola que reparó una pérdida).
    pub(super) fn reducir_ventana(&mut self) {
        let mss = self.mss_datos();
        self.ssthresh = self.cc.al_perder(self.cwnd, mss);
        self.cwnd = self.ssthresh;
        self.reducida_hasta = Some(self.snd_max);
    }

    /// Llegó un ACK con ECE (RFC 3168 6.1.2).
    pub(super) fn reaccionar_ece(&mut self) {
        if !self.ecn_ok || self.en_recup || self.ventana_ya_reducida() {
            return;
        }
        self.reducir_ventana();
        self.ecn_cwr_pendiente = true;
    }
}
