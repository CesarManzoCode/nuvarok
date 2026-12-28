//! La capa física que lleve la tarjeta, con las mismas preguntas para todas:
//! ponerla en marcha, cambiar de canal, encender la radio, medir lo que se oye y
//! dejar la potencia donde se pida.

pub mod g;
pub mod lcn;

/// El contenido de una tabla de una capa física, con el ancho de sus entradas.
pub enum Datos {
    B(&'static [u8]),
    M(&'static [u16]),
    L(&'static [u32]),
}

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;

use controlador::Fallo;

use crate::d11::{D11, anfitrion};
use crate::firmware::{TIPO_G, TIPO_HT, TIPO_LCN, TIPO_N};
use crate::sprom::placa_con;

/// Lo que la placa dice de sí misma para la capa que lleva.
#[derive(Clone)]
pub enum Placa {
    G(g::PlacaG),
    Lcn(lcn::PlacaLcn),
}

impl Placa {
    /// Comprueba la capa y la radio y deja todo listo para iniciarlas.
    pub fn crear(&self, d: &D11) -> Result<Fisica, Fallo> {
        Ok(match self {
            Placa::G(p) => Fisica::G(Box::new(g::FisicaG::nueva(d, p.clone())?)),
            Placa::Lcn(p) => Fisica::Lcn(Box::new(lcn::FisicaLcn::nueva(d, p.clone())?)),
        })
    }
}

pub enum Fisica {
    G(Box<g::FisicaG>),
    Lcn(Box<lcn::FisicaLcn>),
}

impl Fisica {
    pub fn tipo(&self) -> u16 {
        match self {
            Fisica::G(_) => TIPO_G,
            Fisica::Lcn(_) => TIPO_LCN,
        }
    }

    pub fn rev(&self) -> u16 {
        match self {
            Fisica::G(f) => u16::from(f.rev),
            Fisica::Lcn(f) => u16::from(f.rev),
        }
    }

    pub fn describir(&self) -> String {
        match self {
            Fisica::G(f) => format!("capa física G rev {}, radio 2050 rev {}", f.rev, f.radio_rev),
            Fisica::Lcn(f) => format!("capa física LCN rev {}, radio 2064 rev {}", f.rev, f.radio_rev),
        }
    }

    pub fn canal(&self) -> u8 {
        match self {
            Fisica::G(f) => f.canal,
            Fisica::Lcn(f) => f.canal,
        }
    }

    /// Las banderas del microcódigo que pide esta capa con la placa `placa`.
    pub fn banderas_de_anfitrion(&self, placa: u16) -> u64 {
        match self {
            Fisica::G(f) => {
                let mut v = anfitrion::SIM_G;
                if f.rev == 1 {
                    v |= anfitrion::FILTRO_DC_G;
                }
                if placa & placa_con::AMPLIFICADOR != 0 {
                    v |= anfitrion::SUBIR_OFDM;
                }
                if f.radio_rev == 6 {
                    v |= anfitrion::TSSI_4318;
                }
                if f.radio_rev < 6 {
                    v |= anfitrion::RECALCULAR_VCO;
                }
                v
            }
            // La que gobierna la potencia se pone al iniciar la capa.
            Fisica::Lcn(_) => 0,
        }
    }

    /// Lo que se hace antes de cargar el microcódigo.
    pub fn preparar(&mut self, d: &D11) -> Result<(), Fallo> {
        match self {
            Fisica::G(f) => f.preparar(d),
            Fisica::Lcn(_) => Ok(()),
        }
    }

    pub fn iniciar(&mut self, d: &D11, canal: u8) -> Result<(), Fallo> {
        match self {
            Fisica::G(f) => f.iniciar(d, canal),
            Fisica::Lcn(f) => f.iniciar(d, canal),
        }
    }

    pub fn sintonizar(&mut self, d: &D11, canal: u8) -> Result<(), Fallo> {
        match self {
            Fisica::G(f) => f.sintonizar(d, canal),
            Fisica::Lcn(f) => f.sintonizar(d, canal),
        }
    }

    pub fn radio(&mut self, d: &D11, encender: bool) -> Result<(), Fallo> {
        match self {
            Fisica::G(f) => f.radio(d, encender),
            Fisica::Lcn(f) => f.radio(d, encender),
        }
    }

    pub fn antena_de_recepcion(&mut self, d: &D11, antena: Option<u8>) {
        match self {
            Fisica::G(f) => f.antena_de_recepcion(d, antena),
            Fisica::Lcn(f) => f.antena_de_recepcion(d, antena),
        }
    }

    /// Si la capa es de 802.11n o posterior.
    pub fn es_n(&self) -> bool {
        matches!(self.tipo(), TIPO_N | TIPO_HT | TIPO_LCN)
    }

    pub fn es_lcn(&self) -> bool {
        self.tipo() == TIPO_LCN
    }

    /// Las antenas que hay, un bit por cadena.
    pub fn cadenas(&self) -> u8 {
        match self {
            Fisica::G(_) | Fisica::Lcn(_) => 1,
        }
    }

    /// La potencia recibida en dBm. `estado` son las palabras que el
    /// microcódigo anota de la capa física, desde la primera.
    pub fn senal(&self, estado: &[u16; 6], ofdm: bool) -> i8 {
        match self {
            Fisica::G(f) => f.senal(estado[1] as u8, ofdm, estado[3] & 0x0400 != 0),
            Fisica::Lcn(f) => f.senal(estado),
        }
    }

    /// Cuánto antes de cada baliza tiene que despertar el sintetizador, en µs.
    pub fn despertar_sintetizador(&self) -> u16 {
        match self {
            // La radio 8 necesita más.
            Fisica::G(f) => {
                if f.radio_rev == 8 {
                    2400
                } else {
                    500
                }
            }
            Fisica::Lcn(_) => 300,
        }
    }

    pub fn segundo(&mut self, d: &D11) -> Result<(), Fallo> {
        match self {
            Fisica::G(f) => f.segundo(d),
            Fisica::Lcn(f) => f.segundo(d),
        }
    }

    pub fn ajustar_potencia(&mut self, d: &D11, dbm: Option<i8>) -> Result<(), Fallo> {
        match self {
            Fisica::G(f) => f.ajustar_potencia(d, dbm),
            Fisica::Lcn(f) => f.ajustar_potencia(d, dbm),
        }
    }
}
