//! El control de tasa por programa: tras cada cuadro se mira cuánto ocupó y se
//! corrige el cuantizador del siguiente. En H.264 y HEVC el paso del
//! cuantizador se dobla cada 6 puntos, así que cada punto quita o pone cerca de
//! un octavo de los bits. No usa el HuC: vale en cualquier gráfica.

use controlador::familias::video::codec::Tasa;

/// El pedido no dice a cuántos cuadros por segundo va el video.
const CUADROS_POR_SEGUNDO: u64 = 30;
/// Lo que de más puede ocupar un cuadro clave frente a uno predicho.
const PESO_CLAVE: u64 = 4;
/// Cuánto cambia como mucho el cuantizador de un cuadro al siguiente del mismo tipo.
const BAJA: i32 = 2;
const SUBE: i32 = 4;

pub(crate) struct Control {
    fijo: bool,
    /// Bits por cuadro que se buscan y los que no se pasan en un tramo.
    medio: u64,
    techo: u64,
    /// En cuántos cuadros se devuelve lo que se gastó de más o de menos.
    ventana: u64,
    /// Lo gastado por encima de lo previsto (negativo: sobra).
    deuda: i64,
    /// El cuantizador de los cuadros clave y de los demás.
    qp: [i32; 2],
    limites: (i32, i32),
}

impl Control {
    /// `muestras`: las de luma de un cuadro. `limites`: los cuantizadores que
    /// el codificador admite.
    pub fn nuevo(tasa: Option<Tasa>, muestras: u64, limites: (u8, u8)) -> Control {
        let limites = (i32::from(limites.0), i32::from(limites.1));
        let dentro = |q: i32| q.clamp(limites.0, limites.1);
        let (fijo, medio, techo, ventana) = match tasa {
            None => (true, 0, 0, 1),
            Some(Tasa::Fija { .. }) => (true, 0, 0, 1),
            Some(Tasa::Constante { bits_por_segundo }) => {
                let m = u64::from(bits_por_segundo) / CUADROS_POR_SEGUNDO;
                (false, m, m, CUADROS_POR_SEGUNDO)
            }
            // La tasa variable devuelve despacio y deja llegar hasta el máximo.
            Some(Tasa::Variable { bits_por_segundo, maximo }) => {
                let m = u64::from(bits_por_segundo) / CUADROS_POR_SEGUNDO;
                (false, m, (u64::from(maximo) / CUADROS_POR_SEGUNDO).max(m), 4 * CUADROS_POR_SEGUNDO)
            }
        };
        let qp = match tasa {
            Some(Tasa::Fija { cuantizador }) => [i32::from(cuantizador); 2],
            None => [26; 2],
            _ => {
                // El primero, según los bits que tocan por muestra (en milésimas).
                let q = match medio.saturating_mul(1000) / muestras.max(1) {
                    300.. => 24,
                    150.. => 28,
                    70.. => 32,
                    35.. => 36,
                    _ => 40,
                };
                [q - 2, q]
            }
        };
        Control { fijo, medio, techo, ventana, deuda: 0, qp: qp.map(dentro), limites }
    }

    /// El cuantizador del cuadro que viene.
    pub fn qp(&self, clave: bool) -> u32 {
        self.qp[usize::from(!clave)] as u32
    }

    /// Lo que ocupó el cuadro codificado con `qp(clave)`.
    pub fn anotar(&mut self, clave: bool, bytes: usize) {
        if self.fijo || self.medio == 0 {
            return;
        }
        let bits = (bytes as u64).saturating_mul(8);
        let parte = self.deuda / self.ventana as i64;
        let previsto = (self.medio as i64).saturating_sub(parte).max(self.medio as i64 / 4) as u64;
        let mut objetivo = previsto.min(self.techo).max(1);
        if clave {
            objetivo = objetivo.saturating_mul(PESO_CLAVE);
        }
        // Puntos de cuantizador: cuántas veces 9/8 separa lo gastado de lo buscado.
        let (mayor, menor, signo) = if bits >= objetivo { (bits, objetivo, 1) } else { (objetivo, bits.max(1), -1) };
        let mut puntos = 0;
        let mut escala = menor;
        while puntos < SUBE && escala.saturating_mul(9) / 8 <= mayor {
            escala = escala.saturating_mul(9) / 8;
            puntos += 1;
        }
        let cambio = (signo * puntos).clamp(-BAJA, SUBE);
        let i = usize::from(!clave);
        self.qp[i] = (self.qp[i] + cambio).clamp(self.limites.0, self.limites.1);

        // Lo ahorrado solo se guarda hasta una ventana: sin relleno no se recupera.
        let tope = (self.medio.saturating_mul(self.ventana)).min(i64::MAX as u64) as i64;
        let gastado = bits.min(i64::MAX as u64) as i64;
        self.deuda = self.deuda.saturating_add(gastado).saturating_sub(self.medio as i64).clamp(-tope, tope);
    }
}
