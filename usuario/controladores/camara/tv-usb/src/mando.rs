//! El mando a distancia: del código que lee el puente a la tecla que se aprieta
//! y se suelta. El mando no avisa al soltar: una tecla sigue apretada mientras
//! lleguen sus repeticiones.

use controlador::familias::camara::Suceso;

use crate::mandotablas::Mapa;

/// Lo que se lee del receptor de una vez.
pub enum Lectura {
    Nada,
    /// `alterna`: el bit que un mando RC5 cambia en cada pulsación nueva.
    Codigo { codigo: u32, alterna: bool },
    /// La señal de que la última sigue apretada.
    Repite,
}

/// El código de los cuatro octetos de una trama NEC: con la dirección y su
/// complemento, `dirección, orden`; con dirección de 16 bits, los dos octetos y
/// la orden. Sin el complemento de la orden no es de estos mandos.
pub fn codigo_nec([a, no_a, c, no_c]: [u8; 4]) -> Lectura {
    if c ^ no_c != 0xff {
        return Lectura::Nada;
    }
    let codigo = if a ^ no_a == 0xff {
        u32::from(a) << 8 | u32::from(c)
    } else {
        u32::from(a) << 16 | u32::from(no_a) << 8 | u32::from(c)
    };
    Lectura::Codigo { codigo, alterna: false }
}

/// Una trama NEC entre los pulsos que guarda el receptor del RTL2832U: cada
/// octeto es un nivel (bit 7: con señal) y su duración en pasos de 51 µs; un
/// nivel largo ocupa varios seguidos.
pub fn nec(muestras: &[u8]) -> Lectura {
    let mut niveles = [(false, 0u32); 128];
    let mut n = 0usize;
    for &m in muestras {
        let (senal, micros) = (m & 0x80 != 0, u32::from(m & 0x7f) * 51);
        match n.checked_sub(1).and_then(|i| niveles.get_mut(i)) {
            Some(ultimo) if ultimo.0 == senal => ultimo.1 = ultimo.1.saturating_add(micros),
            _ => {
                let Some(nuevo) = niveles.get_mut(n) else { break };
                *nuevo = (senal, micros);
                n += 1;
            }
        }
    }
    let niveles = niveles.get(..n).unwrap_or_default();
    // La cabecera: 9 ms de señal y el silencio que dice si es trama o repetición.
    let Some(i) = niveles.iter().position(|&(s, d)| s && (7000..11000).contains(&d)) else { return Lectura::Nada };
    let Some(resto) = niveles.get(i + 1..) else { return Lectura::Nada };
    match resto.first() {
        Some(&(false, d)) if (3600..5400).contains(&d) => {}
        Some(&(false, d)) if (1750..2750).contains(&d) => return Lectura::Repite,
        _ => return Lectura::Nada,
    }
    // 32 bits, el menor primero: señal corta y silencio corto (0) o largo (1).
    let mut octetos = [0u8; 4];
    let mut pares = resto.get(1..).unwrap_or_default().chunks_exact(2);
    for bit in 0..32usize {
        let Some(&[(true, pulso), (false, silencio)]) = pares.next() else { return Lectura::Nada };
        if !(260..860).contains(&pulso) || !(300..2200).contains(&silencio) {
            return Lectura::Nada;
        }
        if silencio > 1100
            && let Some(o) = octetos.get_mut(bit / 8)
        {
            *o |= 1 << (bit % 8);
        }
    }
    codigo_nec(octetos)
}

/// Las lecturas seguidas que pueden fallar antes de dejar el mando.
const ERRORES_SEGUIDOS: u32 = 8;

pub struct Mando {
    mapa: Mapa,
    ritmo_ns: i64,
    sosten_ns: i64,
    proxima: i64,
    /// El código, su bit alterno y la tecla que está apretada.
    apretada: Option<(u32, bool, u16, u16)>,
    vence: i64,
    errores: u32,
}

impl Mando {
    /// `ritmo_ms`: cada cuánto se lee.
    pub fn nuevo(mapa: Mapa, ritmo_ms: u64, ahora: i64) -> Mando {
        let ritmo_ns = i64::try_from(ritmo_ms.saturating_mul(1_000_000)).unwrap_or(i64::MAX);
        // Entre dos lecturas puede perderse una repetición.
        let sosten_ns = ritmo_ns.saturating_add(150_000_000);
        Mando { mapa, ritmo_ns, sosten_ns, proxima: ahora, apretada: None, vence: 0, errores: 0 }
    }

    pub fn plazo(&self) -> Option<i64> {
        let lectura = (self.errores < ERRORES_SEGUIDOS).then_some(self.proxima);
        let suelta = self.apretada.map(|_| self.vence);
        [lectura, suelta].into_iter().flatten().min()
    }

    pub fn toca(&self, ahora: i64) -> bool {
        self.errores < ERRORES_SEGUIDOS && ahora >= self.proxima
    }

    pub fn leido(&mut self, ahora: i64, lectura: Lectura, sucesos: &mut alloc::vec::Vec<Suceso>) {
        self.proxima = ahora.saturating_add(self.ritmo_ns);
        self.errores = 0;
        match lectura {
            Lectura::Nada => {}
            Lectura::Repite => self.vence = ahora.saturating_add(self.sosten_ns),
            Lectura::Codigo { codigo, alterna } => {
                if !self.apretada.is_some_and(|(c, a, ..)| c == codigo && a == alterna) {
                    self.soltar(sucesos);
                    let Some(&(_, pagina, uso)) = self.mapa.iter().find(|t| t.0 == codigo) else { return };
                    self.apretada = Some((codigo, alterna, pagina, uso));
                    sucesos.push(Suceso::Tecla { pagina, uso, presionada: true });
                }
                self.vence = ahora.saturating_add(self.sosten_ns);
            }
        }
    }

    /// Una lectura fallida; `true` si con ella se deja de leer.
    pub fn fallo(&mut self, ahora: i64) -> bool {
        self.proxima = ahora.saturating_add(self.ritmo_ns);
        self.errores = self.errores.saturating_add(1);
        self.errores == ERRORES_SEGUIDOS
    }

    /// Suelta la tecla que dejó de repetirse.
    pub fn vencer(&mut self, ahora: i64, sucesos: &mut alloc::vec::Vec<Suceso>) {
        if ahora >= self.vence {
            self.soltar(sucesos);
        }
    }

    fn soltar(&mut self, sucesos: &mut alloc::vec::Vec<Suceso>) {
        if let Some((_, _, pagina, uso)) = self.apretada.take() {
            sucesos.push(Suceso::Tecla { pagina, uso, presionada: false });
        }
    }
}
