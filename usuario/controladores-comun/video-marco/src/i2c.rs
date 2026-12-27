//! I²C a mano sobre dos líneas de colector abierto, para las gráficas que leen
//! el EDID moviendo pines.

use controlador::{Causa, Fallo, espera};
use pantalla::ddc::{Datos, Ddc, Tramo};

/// Las dos líneas. `true` suelta la línea (la sube la resistencia); `false` la
/// tira a cero.
pub trait Lineas {
    fn reloj(&mut self, suelta: bool);
    fn datos(&mut self, suelta: bool);
    fn lee_reloj(&mut self) -> bool;
    fn lee_datos(&mut self) -> bool;
}

/// Medio ciclo, unos 50 kHz.
const MEDIO_US: u64 = 10;
/// Lo que un monitor puede retener el reloj.
const ESTIRADO_US: u64 = 2200;

pub struct Manual<L: Lineas>(pub L);

impl<L: Lineas> Manual<L> {
    fn pausa() {
        espera::pausa_us(MEDIO_US);
    }

    fn subir_reloj(&mut self) -> Result<(), Fallo> {
        self.0.reloj(true);
        let l = &mut self.0;
        if !espera::hasta(ESTIRADO_US, || l.lee_reloj()) {
            return Err(Fallo::plazo("I²C: el reloj se quedó abajo"));
        }
        Self::pausa();
        Ok(())
    }

    fn inicio(&mut self) -> Result<(), Fallo> {
        self.0.datos(true);
        self.subir_reloj()?;
        self.0.datos(false);
        Self::pausa();
        self.0.reloj(false);
        Self::pausa();
        Ok(())
    }

    fn parada(&mut self) {
        self.0.datos(false);
        Self::pausa();
        let _ = self.subir_reloj();
        self.0.datos(true);
        Self::pausa();
    }

    fn bit(&mut self, v: bool) -> Result<bool, Fallo> {
        self.0.datos(v);
        Self::pausa();
        self.subir_reloj()?;
        let leido = self.0.lee_datos();
        self.0.reloj(false);
        Self::pausa();
        Ok(leido)
    }

    fn escribir(&mut self, byte: u8) -> Result<(), Fallo> {
        for n in (0..8).rev() {
            self.bit(byte >> n & 1 != 0)?;
        }
        // El que recibe contesta tirando la línea.
        if self.bit(true)? {
            return Err(Fallo::nuevo(Causa::Ausente, "I²C: nadie contesta"));
        }
        Ok(())
    }

    fn leer(&mut self, seguir: bool) -> Result<u8, Fallo> {
        let mut byte = 0u8;
        for _ in 0..8 {
            byte = byte << 1 | u8::from(self.bit(true)?);
        }
        self.bit(!seguir)?;
        Ok(byte)
    }

    fn tramos(&mut self, tramos: &mut [Tramo<'_>]) -> Result<(), Fallo> {
        for t in tramos.iter_mut() {
            self.inicio()?;
            match &mut t.datos {
                Datos::Escribir(d) => {
                    self.escribir(t.direccion << 1)?;
                    for &b in d.iter() {
                        self.escribir(b)?;
                    }
                }
                Datos::Leer(d) => {
                    self.escribir(t.direccion << 1 | 1)?;
                    let largo = d.len();
                    for (i, b) in d.iter_mut().enumerate() {
                        *b = self.leer(i + 1 < largo)?;
                    }
                }
            }
        }
        Ok(())
    }
}

impl<L: Lineas> Ddc for Manual<L> {
    fn transferir(&mut self, tramos: &mut [Tramo<'_>]) -> Result<(), Fallo> {
        // Un aparato a medias puede tener los datos abajo: se le dan relojes.
        self.0.datos(true);
        for _ in 0..9 {
            if self.0.lee_datos() {
                break;
            }
            self.0.reloj(false);
            Self::pausa();
            self.subir_reloj()?;
        }
        let r = self.tramos(tramos);
        self.parada();
        r
    }
}
