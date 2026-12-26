//! Sumar los contadores del chip, que dan la vuelta y no siempre empiezan en
//! cero.

/// Un contador de `bits` bits que corre libre: se acumula la diferencia.
#[derive(Clone, Copy, Debug, Default)]
pub struct Corrido {
    anterior: u64,
    visto: bool,
    pub total: u64,
}

impl Corrido {
    pub fn leer(&mut self, valor: u64, bits: u32) {
        let mascara = if bits >= 64 { u64::MAX } else { (1u64 << bits) - 1 };
        if self.visto {
            self.total = self.total.saturating_add(valor.wrapping_sub(self.anterior) & mascara);
        }
        self.anterior = valor & mascara;
        self.visto = true;
    }

    /// Tras reiniciar el chip, el próximo valor es la nueva referencia.
    pub fn reiniciado(&mut self) {
        self.visto = false;
    }
}
