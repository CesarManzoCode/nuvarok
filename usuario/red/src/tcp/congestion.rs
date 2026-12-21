//! Control de congestión: **CUBIC** (RFC 9438) con salida de arranque lento por
//! retardo **HyStart++** (RFC 9406). Es el algoritmo que usan Linux, Windows,
//! macOS y FreeBSD por omisión; aquí se escribió desde la descripción de los
//! RFC, con aritmética entera (el programa no usa coma flotante).
//!
//! # Cómo funciona
//! - **Arranque lento** (`cwnd < ssthresh`): la ventana crece lo que se
//!   confirma, a lo más 2 segmentos por ACK (conteo de bytes, RFC 3465). El
//!   retardo manda: si el mínimo de RTT de una ronda sube más que un umbral
//!   sobre el de la ronda anterior (4 a 16 ms, un octavo del RTT), se entra a
//!   «arranque lento conservador» (crece 4 veces más despacio) y, si el
//!   retardo no baja en 5 rondas, se sale a evitación de congestión con
//!   `ssthresh = cwnd` (HyStart++). No se aplica con menos de 16 segmentos.
//! - **Evitación** (`cwnd ≥ ssthresh`): la ventana sigue la curva cúbica
//!   `W(t) = C·(t − K)³ + W_max` con `C = 0,4`: sube rápido lejos del punto de
//!   la última pérdida, casi plana al llegar a `W_max` (donde estuvo bien) y
//!   luego explora de nuevo con más y más prisa. `K` es lo que tarda en volver a
//!   `W_max`. No depende del RTT, así que no castiga a los enlaces lentos. Por
//!   debajo de la estimación de un TCP clásico (`W_est`), se usa esa (región
//!   amistosa con Reno).
//! - **Pérdida** (tres ACK repetidos o SACK): `ssthresh = 0,7·cwnd` (β de CUBIC)
//!   con convergencia rápida (si una pérdida llega antes de recuperar el
//!   `W_max` anterior, se cede más espacio a los demás flujos).
//! - **Tiempo agotado**: `ssthresh = 0,7·cwnd`; la ventana vuelve a 1 segmento
//!   (la pone el llamador) y todo empieza de nuevo en arranque lento.
//!
//! Las ventanas están en bytes; `mss` es el tamaño del segmento de datos.

const MS: i64 = 1_000_000;

/// Ventana inicial: 10 segmentos (RFC 6928).
pub fn ventana_inicial(mss: usize) -> usize {
    10 * mss
}

/// Raíz cúbica entera (por abajo).
fn raiz_cubica(n: u128) -> u128 {
    let (mut bajo, mut alto) = (0u128, 1u128 << 40);
    while bajo < alto {
        let medio = (bajo + alto).div_ceil(2);
        if medio * medio * medio <= n {
            bajo = medio;
        } else {
            alto = medio - 1;
        }
    }
    bajo
}

/// Lo que el algoritmo necesita saber de un ACK.
#[derive(Clone, Copy, Debug)]
pub struct Ack {
    /// Bytes confirmados de golpe (acumulados).
    pub bytes: usize,
    /// Una muestra de RTT de este ACK (ns), si la dio.
    pub rtt: Option<i64>,
    /// El instante.
    pub ahora: i64,
    /// Nuevo `snd_una`.
    pub una: u32,
    /// `snd_nxt` en este momento.
    pub siguiente: u32,
    pub mss: usize,
}

#[derive(Clone, Debug)]
pub struct Cubic {
    /// La ventana (bytes) en la última pérdida, tras la convergencia rápida.
    w_max: usize,
    /// El `w_max` anterior, para la convergencia rápida.
    w_max_anterior: usize,
    /// Cuándo empezó la época actual de crecimiento cúbico.
    epoca: Option<i64>,
    k_ms: i64,
    origen: usize,
    /// Estimación de un TCP clásico (región amistosa).
    w_est: usize,
    // HyStart++
    fin_ronda: u32,
    ronda_activa: bool,
    min_rtt_ronda: i64,
    min_rtt_anterior: i64,
    muestras: u32,
    css: bool,
    css_rondas: u32,
    css_base: i64,
}

impl Cubic {
    pub fn nuevo() -> Cubic {
        Cubic {
            w_max: 0,
            w_max_anterior: 0,
            epoca: None,
            k_ms: 0,
            origen: 0,
            w_est: 0,
            fin_ronda: 0,
            ronda_activa: false,
            min_rtt_ronda: i64::MAX,
            min_rtt_anterior: i64::MAX,
            muestras: 0,
            css: false,
            css_rondas: 0,
            css_base: i64::MAX,
        }
    }

    /// Empieza de nuevo el crecimiento cúbico (después de una recuperación o
    /// de estar sin enviar).
    pub fn reiniciar_epoca(&mut self) {
        self.epoca = None;
    }

    /// Una pérdida detectada por ACK repetidos: devuelve el nuevo `ssthresh`.
    pub fn al_perder(&mut self, cwnd: usize, mss: usize) -> usize {
        // Convergencia rápida (RFC 9438 4.7).
        self.w_max_anterior = self.w_max;
        self.w_max = if cwnd < self.w_max_anterior { cwnd * 17 / 20 } else { cwnd };
        self.epoca = None;
        self.css = false;
        (cwnd * 7 / 10).max(2 * mss)
    }

    /// Venció el temporizador de retransmisión: devuelve el nuevo `ssthresh`.
    pub fn al_vencer(&mut self, cwnd: usize, mss: usize) -> usize {
        self.al_perder(cwnd, mss)
    }

    /// Se confirmaron `ack.bytes` bytes y no se está en recuperación: crece la ventana.
    pub fn al_confirmar(&mut self, cwnd: &mut usize, ssthresh: &mut usize, ack: &Ack) {
        let mss = ack.mss.max(1);
        if *cwnd < *ssthresh {
            self.arranque_lento(cwnd, ssthresh, ack);
            return;
        }
        // Evitación de congestión.
        if self.epoca.is_none() {
            self.epoca = Some(ack.ahora);
            if *cwnd < self.w_max {
                let faltan = ((self.w_max - *cwnd) / mss).max(1) as u128;
                // K³ = (W_max − cwnd) / C con C = 0,4 (segmentos y segundos): en ms³, ×2,5·10⁹.
                self.k_ms = raiz_cubica(faltan * 2_500_000_000) as i64;
                self.origen = self.w_max;
            } else {
                self.k_ms = 0;
                self.origen = *cwnd;
            }
            self.w_est = *cwnd;
        }
        let inicio = self.epoca.unwrap_or(ack.ahora);
        // El objetivo se calcula un RTT más adelante (RFC 9438 4.2).
        let rtt_ms = ack.rtt.unwrap_or(0).max(0) / MS;
        let t_ms = ((ack.ahora - inicio).max(0) / MS).saturating_add(rtt_ms);
        let d = (t_ms - self.k_ms) as i128;
        let w_cubico = (self.origen as i128 + d * d * d * 4 * mss as i128 / 10_000_000_000i128).max(0) as usize;
        // Estimación de un Reno amistoso: crece α = 3(1−β)/(1+β) ≈ 9/17 segmentos por RTT.
        let incremento_est = (ack.bytes as u128 * mss as u128 * 9 / 17 / (*cwnd).max(1) as u128) as usize;
        self.w_est = self.w_est.saturating_add(incremento_est);
        if w_cubico < self.w_est {
            *cwnd = (*cwnd).max(self.w_est);
        } else {
            let objetivo = w_cubico.clamp(*cwnd, *cwnd + *cwnd / 2);
            let inc = ((objetivo - *cwnd) as u128 * ack.bytes as u128 / (*cwnd).max(1) as u128) as usize;
            let minimo = (ack.bytes as u128 * mss as u128 / (100 * (*cwnd).max(1)) as u128) as usize;
            *cwnd += inc.max(minimo);
        }
    }

    fn arranque_lento(&mut self, cwnd: &mut usize, ssthresh: &mut usize, ack: &Ack) {
        let mss = ack.mss.max(1);
        // Rondas de HyStart++: una ronda termina cuando se confirma lo que estaba en vuelo al empezarla.
        if !self.ronda_activa || super::marcador::mayor_igual(ack.una, self.fin_ronda) {
            if self.ronda_activa {
                if self.css {
                    self.css_rondas += 1;
                    if self.css_rondas >= 5 {
                        // El retardo no bajó: era congestión de verdad.
                        *ssthresh = *cwnd;
                        self.css = false;
                        return;
                    }
                }
                self.min_rtt_anterior = self.min_rtt_ronda;
            }
            self.ronda_activa = true;
            self.fin_ronda = ack.siguiente;
            self.min_rtt_ronda = i64::MAX;
            self.muestras = 0;
        }
        if let Some(r) = ack.rtt {
            if r > 0 {
                self.min_rtt_ronda = self.min_rtt_ronda.min(r);
                self.muestras += 1;
            }
        }
        if *cwnd >= 16 * mss && self.muestras >= 8 && self.min_rtt_anterior != i64::MAX {
            if !self.css {
                let umbral = (self.min_rtt_anterior / 8).clamp(4 * MS, 16 * MS);
                if self.min_rtt_ronda >= self.min_rtt_anterior.saturating_add(umbral) {
                    self.css = true;
                    self.css_rondas = 0;
                    self.css_base = self.min_rtt_ronda;
                }
            } else if self.min_rtt_ronda < self.css_base {
                // El retardo bajó: fue una falsa alarma; vuelve el arranque lento.
                self.css = false;
            }
        }
        let crece = ack.bytes.min(2 * mss);
        *cwnd += if self.css { (crece / 4).max(1) } else { crece };
    }
}
