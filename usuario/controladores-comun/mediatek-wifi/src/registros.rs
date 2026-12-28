//! Los registros del chip, lleguen por PCIe, USB o SDIO.

use alloc::string::String;

use controlador::{Fallo, espera};

/// Acceso a los registros por su dirección dentro del chip.
pub trait Bus {
    fn leer(&mut self, registro: u32) -> u32;
    fn escribir(&mut self, registro: u32, valor: u32);

    /// Apaga los bits de `quitar`, enciende los de `poner`; devuelve lo escrito.
    fn cambiar(&mut self, registro: u32, quitar: u32, poner: u32) -> u32 {
        let v = self.leer(registro) & !quitar | poner;
        self.escribir(registro, v);
        v
    }

    fn poner(&mut self, registro: u32, bits: u32) {
        self.cambiar(registro, 0, bits);
    }

    fn quitar(&mut self, registro: u32, bits: u32) {
        self.cambiar(registro, bits, 0);
    }

    /// Palabras seguidas a partir de `registro`; el resto se rellena con ceros.
    fn escribir_bloque(&mut self, registro: u32, datos: &[u8]) {
        for (n, trozo) in datos.chunks(4).enumerate() {
            let mut p = [0u8; 4];
            p[..trozo.len()].copy_from_slice(trozo);
            self.escribir(registro.wrapping_add(4 * n as u32), u32::from_le_bytes(p));
        }
    }

    fn leer_bloque(&mut self, registro: u32, destino: &mut [u8]) {
        for (n, trozo) in destino.chunks_mut(4).enumerate() {
            let p = self.leer(registro.wrapping_add(4 * n as u32)).to_le_bytes();
            let largo = trozo.len();
            trozo.copy_from_slice(&p[..largo]);
        }
    }

    /// El aparato ya no contesta.
    fn ausente(&self) -> bool;

    /// El primer acceso que falló, si el bus puede fallar.
    fn fallo(&self) -> Option<String> {
        None
    }
}

/// El valor de un campo de `registro` según su máscara.
pub const fn campo(valor: u32, mascara: u32) -> u32 {
    (valor & mascara) >> mascara.trailing_zeros()
}

/// `valor` colocado en el campo de `mascara`.
pub const fn en(valor: u32, mascara: u32) -> u32 {
    (valor << mascara.trailing_zeros()) & mascara
}

/// Los bits `h..=l`.
pub const fn mascara(h: u32, l: u32) -> u32 {
    (u32::MAX >> (31 - h)) & (u32::MAX << l)
}

/// Espera a que `registro & mascara == esperado`, con un fallo que dice cuál.
pub fn esperar(bus: &mut dyn Bus, que: &str, plazo_us: u64, registro: u32, mascara: u32, esperado: u32) -> Result<u32, Fallo> {
    let r = espera::bits(que, plazo_us, mascara, esperado, || bus.leer(registro));
    match r {
        Ok(v) => Ok(v),
        Err(f) => {
            let causa = bus.fallo().unwrap_or_default();
            Err(f.en(&alloc::format!("registro {:#010x} {}", registro, causa)))
        }
    }
}

/// Como `esperar`, diciendo solo si se cumplió.
pub fn hubo(bus: &mut dyn Bus, plazo_us: u64, registro: u32, mascara: u32, esperado: u32) -> bool {
    espera::hasta(plazo_us, || bus.leer(registro) & mascara == esperado)
}
