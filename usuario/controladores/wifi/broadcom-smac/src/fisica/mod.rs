//! La capa física que lleve la tarjeta, con las mismas preguntas para todas:
//! ponerla en marcha, cambiar de canal, encender la radio, medir lo que se oye y
//! dejar la potencia donde se pida.

pub mod g;
pub mod ht;
pub mod lcn;
pub mod lp;
pub mod n;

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
use crate::firmware::{TIPO_G, TIPO_HT, TIPO_LCN, TIPO_LP, TIPO_N};
use crate::sprom::placa_con;

/// Lo que la placa dice de sí misma para la capa que lleva.
#[derive(Clone)]
pub enum Placa {
    G(g::PlacaG),
    Ht(ht::PlacaHt),
    Lcn(lcn::PlacaLcn),
    Lp(lp::PlacaLp),
    N(n::PlacaN),
}

impl Placa {
    /// Comprueba la capa y la radio y deja todo listo para iniciarlas.
    pub fn crear(&self, d: &D11) -> Result<Fisica, Fallo> {
        Ok(match self {
            Placa::G(p) => Fisica::G(Box::new(g::FisicaG::nueva(d, p.clone())?)),
            Placa::Lcn(p) => Fisica::Lcn(Box::new(lcn::FisicaLcn::nueva(d, p.clone())?)),
            Placa::Ht(p) => Fisica::Ht(Box::new(ht::FisicaHt::nueva(d, p.clone())?)),
            Placa::Lp(p) => Fisica::Lp(Box::new(lp::FisicaLp::nueva(d, p.clone())?)),
            Placa::N(p) => Fisica::N(Box::new(n::FisicaN::nueva(d, p.clone())?)),
        })
    }
}

pub enum Fisica {
    G(Box<g::FisicaG>),
    Ht(Box<ht::FisicaHt>),
    Lcn(Box<lcn::FisicaLcn>),
    Lp(Box<lp::FisicaLp>),
    N(Box<n::FisicaN>),
}

impl Fisica {
    pub fn tipo(&self) -> u16 {
        match self {
            Fisica::G(_) => TIPO_G,
            Fisica::Lcn(_) => TIPO_LCN,
            Fisica::Lp(_) => TIPO_LP,
            Fisica::Ht(_) => TIPO_HT,
            Fisica::N(_) => TIPO_N,
        }
    }

    pub fn rev(&self) -> u16 {
        match self {
            Fisica::G(f) => u16::from(f.rev),
            Fisica::Lcn(f) => u16::from(f.rev),
            Fisica::Lp(f) => u16::from(f.rev),
            Fisica::Ht(f) => u16::from(f.rev),
            Fisica::N(f) => u16::from(f.rev),
        }
    }

    pub fn describir(&self) -> String {
        match self {
            Fisica::G(f) => format!("capa física G rev {}, radio 2050 rev {}", f.rev, f.radio_rev),
            Fisica::Lcn(f) => format!("capa física LCN rev {}, radio 2064 rev {}", f.rev, f.radio_rev),
            Fisica::Lp(f) => format!("capa física LP rev {}, radio 2062 rev {}", f.rev, f.radio_rev),
            Fisica::Ht(f) => format!("capa física HT rev {}, radio 2059 rev {}", f.rev, f.radio_rev),
            Fisica::N(f) => {
                let radio = if f.rev < 3 { "2055" } else { "2056" };
                format!("capa física N rev {}, radio {radio} rev {}", f.rev, f.radio_rev)
            }
        }
    }

    pub fn canal(&self) -> u8 {
        match self {
            Fisica::G(f) => f.canal,
            Fisica::Lcn(f) => f.canal,
            Fisica::Lp(f) => f.canal,
            Fisica::Ht(f) => f.canal,
            Fisica::N(f) => f.canal,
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
            // Las que pide la capa se ponen al iniciarla.
            Fisica::Ht(_) | Fisica::Lcn(_) | Fisica::Lp(_) | Fisica::N(_) => 0,
        }
    }

    /// Lo que se hace antes de cargar el microcódigo.
    pub fn preparar(&mut self, d: &D11) -> Result<(), Fallo> {
        match self {
            Fisica::G(f) => f.preparar(d),
            Fisica::Ht(_) | Fisica::Lcn(_) | Fisica::Lp(_) | Fisica::N(_) => Ok(()),
        }
    }

    pub fn iniciar(&mut self, d: &D11, canal: u8) -> Result<(), Fallo> {
        match self {
            Fisica::G(f) => f.iniciar(d, canal),
            Fisica::Lcn(f) => f.iniciar(d, canal),
            Fisica::Lp(f) => f.iniciar(d, canal),
            Fisica::Ht(f) => f.iniciar(d, canal),
            Fisica::N(f) => f.iniciar(d, canal),
        }
    }

    pub fn sintonizar(&mut self, d: &D11, canal: u8) -> Result<(), Fallo> {
        match self {
            Fisica::G(f) => f.sintonizar(d, canal),
            Fisica::Lcn(f) => f.sintonizar(d, canal),
            Fisica::Lp(f) => f.sintonizar(d, canal),
            Fisica::Ht(f) => f.sintonizar(d, canal),
            Fisica::N(f) => f.sintonizar(d, canal),
        }
    }

    pub fn radio(&mut self, d: &D11, encender: bool) -> Result<(), Fallo> {
        match self {
            Fisica::G(f) => f.radio(d, encender),
            Fisica::Lcn(f) => f.radio(d, encender),
            Fisica::Lp(f) => f.radio(d, encender),
            Fisica::Ht(f) => f.radio(d, encender),
            Fisica::N(f) => f.radio(d, encender),
        }
    }

    pub fn antena_de_recepcion(&mut self, d: &D11, antena: Option<u8>) {
        match self {
            Fisica::G(f) => f.antena_de_recepcion(d, antena),
            Fisica::Lcn(f) => f.antena_de_recepcion(d, antena),
            Fisica::Lp(f) => f.antena_de_recepcion(d, antena),
            // Se recibe siempre por todas las cadenas.
            Fisica::Ht(_) | Fisica::N(_) => {}
        }
    }

    /// Si la capa es de 802.11n o posterior.
    pub fn es_n(&self) -> bool {
        matches!(self.tipo(), TIPO_N | TIPO_HT | TIPO_LCN)
    }

    pub fn es_lcn(&self) -> bool {
        self.tipo() == TIPO_LCN
    }

    /// Si la cabecera de envío lleva la segunda palabra de capa física.
    pub fn segunda_palabra(&self) -> bool {
        self.es_n() || self.tipo() == TIPO_LP
    }

    /// Las antenas que hay, un bit por cadena.
    pub fn cadenas(&self) -> u8 {
        match self {
            Fisica::G(_) | Fisica::Lcn(_) | Fisica::Lp(_) => 1,
            Fisica::Ht(f) => f.cadenas(),
            Fisica::N(f) => f.cadenas(),
        }
    }

    /// La potencia recibida en dBm. `estado` son las palabras que el
    /// microcódigo anota de la capa física, desde la primera.
    pub fn senal(&self, estado: &[u16; 6], ofdm: bool) -> i8 {
        match self {
            Fisica::G(f) => f.senal(estado[1] as u8, ofdm, estado[3] & 0x0400 != 0),
            Fisica::Lcn(f) => f.senal(estado),
            Fisica::Lp(f) => f.senal(estado),
            Fisica::Ht(f) => f.senal(estado),
            Fisica::N(f) => f.senal(estado),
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
            Fisica::Lp(_) => 500,
            Fisica::Ht(_) | Fisica::N(_) => 2048,
        }
    }

    /// El ruido de fondo en dBm; 0 si no se sabe (solo lo mide la capa G).
    pub fn ruido(&self) -> i8 {
        match self {
            Fisica::G(f) => f.ruido(),
            _ => 0,
        }
    }

    pub fn segundo(&mut self, d: &D11) -> Result<(), Fallo> {
        match self {
            Fisica::G(f) => f.segundo(d),
            Fisica::Lcn(f) => f.segundo(d),
            Fisica::Lp(f) => f.segundo(d),
            // No hay calibraciones periódicas.
            Fisica::Ht(_) | Fisica::N(_) => Ok(()),
        }
    }

    pub fn ajustar_potencia(&mut self, d: &D11, dbm: Option<i8>) -> Result<(), Fallo> {
        match self {
            Fisica::G(f) => f.ajustar_potencia(d, dbm),
            Fisica::Lcn(f) => f.ajustar_potencia(d, dbm),
            Fisica::Lp(f) => f.ajustar_potencia(d, dbm),
            Fisica::Ht(f) => f.ajustar_potencia(d, dbm),
            // La potencia es la del índice fijo de la tabla.
            Fisica::N(_) => match dbm {
                None => Ok(()),
                Some(_) => Err(Fallo::no_soportado("elegir la potencia de envío con la capa N")),
            },
        }
    }
}
