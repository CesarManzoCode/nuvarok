//! Puertos paralelo: el de la placa (ACPI `PNP0400`, `PNP0401`) y los de las
//! tarjetas PCI y PCIe. Las tarjetas que además traen puertos serie en la misma
//! función los ofrecen desde aquí.
//!
//! Declaración: `docs/declaraciones/ctl-periferico-paralelo.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod motor;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca as nv;
use biblioteca::interfaz::Paquete;
use comun_buses::puertos::de_bar;
use comun_periferico::motor::{BancoPuertos, Puertos};
use comun_periferico::placa::{self, Forma, Linea, Placa};
use controlador::buses::acpi::{AparatoAcpi, PuertosEs, Recurso};
use controlador::familias::periferico::{
    CambioPeriferico, ControladorPeriferico, Funcion, Periferico, PuertoParalelo, PuertoSerial,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::{AparatoModulo, Causa, Con, Contexto, Fallo, Regla};
use motor::{Paralelo, Rarezas};
use nv::Aparato;
use nv::sinc::Mutex;
use nv::tiempo::monotonico;

/// Un puerto de una tarjeta: el BAR de los registros (y desde qué puerto de
/// él) y el BAR de los de ECP.
#[derive(Clone, Copy)]
struct Lugar {
    bar: u32,
    desde: u16,
    alto: Option<u32>,
}

const fn lugar(bar: u32, alto: u32) -> Lugar {
    Lugar { bar, desde: 0, alto: Some(alto) }
}

const fn sin_ecp(bar: u32) -> Lugar {
    Lugar { bar, desde: 0, alto: None }
}

const fn fijo(desde: u16) -> Lugar {
    Lugar { bar: 0, desde, alto: None }
}

/// Qué trae una tarjeta.
#[derive(Clone, Copy)]
enum Traza {
    Puertos(&'static [Lugar]),
    /// NetMos: el subsistema es `0x00PS`, P paralelos y S serie. Con los BAR de
    /// los paralelos y el primero de los serie (uno por BAR).
    Netmos { paralelos: &'static [Lugar], serie: u32 },
    /// Paralelos y serie fijos.
    Mezcla { paralelos: &'static [Lugar], serie: Forma },
}

#[derive(Clone, Copy)]
struct Tarjeta {
    regla: Regla,
    traza: Traza,
    rarezas: Rarezas,
    /// La velocidad con divisor 1 de sus puertos serie.
    base: u32,
}

const NINGUNA: Rarezas = Rarezas { ecr_mascara: 0, sin_fifo_compatible: false, sin_fifo_ecp: false, sin_epp: false };
/// Las Oxford quieren 00001 en los bits bajos del ECR; su FIFO compatible no sirve.
const OXFORD_952: Rarezas = Rarezas { ecr_mascara: 0xe0, sin_fifo_compatible: true, sin_fifo_ecp: false, sin_epp: false };
const OXFORD_954: Rarezas = Rarezas { ecr_mascara: 0xe0, sin_fifo_compatible: true, sin_fifo_ecp: true, sin_epp: false };

const fn puertos(regla: Regla, lugares: &'static [Lugar]) -> Tarjeta {
    Tarjeta { regla, traza: Traza::Puertos(lugares), rarezas: NINGUNA, base: BASE_SERIE }
}

const fn oxford(aparato: u16, rarezas: Rarezas) -> Tarjeta {
    Tarjeta { regla: Regla::pci(OXFORD, aparato), traza: Traza::Puertos(UNO_01), rarezas, base: BASE_SERIE }
}

const fn netmos(aparato: u16, paralelos: &'static [Lugar], serie: u32) -> Tarjeta {
    Tarjeta {
        regla: Regla::pci(NETMOS, aparato),
        traza: Traza::Netmos { paralelos, serie },
        rarezas: NINGUNA,
        base: BASE_SERIE,
    }
}

const fn mezcla(regla: Regla, paralelos: &'static [Lugar], serie: Forma) -> Tarjeta {
    Tarjeta { regla, traza: Traza::Mezcla { paralelos, serie }, rarezas: NINGUNA, base: BASE_SERIE }
}

/// Una combinada cuyos puertos serie tienen reloj propio.
const fn mezcla_a(base: u32, regla: Regla, paralelos: &'static [Lugar], serie: Forma) -> Tarjeta {
    Tarjeta { regla, traza: Traza::Mezcla { paralelos, serie }, rarezas: NINGUNA, base }
}

const fn timedia(subsistema: u16, paralelos: &'static [Lugar]) -> Tarjeta {
    let regla = Regla::pci(TIMEDIA, 0x7168).subsistema(TIMEDIA, subsistema);
    mezcla_a(921_600, regla, paralelos, Forma::Seguidos { bar: 0, primero: 0, cuantos: 1 })
}

/// Las de la serie 0x7268 de Timedia solo traen paralelos.
const fn timedia_par(subsistema: u16, paralelos: &'static [Lugar]) -> Tarjeta {
    puertos(Regla::pci(TIMEDIA, 0x7268).subsistema(TIMEDIA, subsistema), paralelos)
}

const fn sunix(subsistema: u16, serie: u8) -> Tarjeta {
    let regla = Regla::pci(SUNIX, 0x1999).subsistema(SUNIX, subsistema);
    mezcla_a(921_600, regla, UNO_12, Forma::Seguidos { bar: 0, primero: 0, cuantos: serie })
}

const fn brainboxes(aparato: u16, serie: u8, base: u32) -> Tarjeta {
    let regla = Regla::pci(BRAINBOXES, aparato);
    mezcla_a(base, regla, PAR_3, Forma::Seguidos { bar: 2, primero: 0, cuantos: serie })
}

const OXFORD: u16 = 0x1415;
const NETMOS: u16 = 0x9710;
const NETMOS_SUB: u16 = 0xa000;
const BRAINBOXES: u16 = 0x135a;
const SIIG: u16 = 0x131f;
const LAVA: u16 = 0x1407;
const SYBA: u16 = 0x1592;
const AVLAB: u16 = 0x14db;
const WCHCN: u16 = 0x4348;
const WCHIC: u16 = 0x1c00;
const TITAN: u16 = 0x14d2;
const TIMEDIA: u16 = 0x1409;
const SUNIX: u16 = 0x1fd4;

const UNO_01: &[Lugar] = &[lugar(0, 1)];
const UNO_0: &[Lugar] = &[sin_ecp(0)];
const DOS_0123: &[Lugar] = &[lugar(0, 1), lugar(2, 3)];
const PAR_0: &[Lugar] = &[sin_ecp(0)];
const PAR_1: &[Lugar] = &[sin_ecp(1)];
const PAR_2: &[Lugar] = &[sin_ecp(2)];
const PAR_3: &[Lugar] = &[sin_ecp(3)];
const PAR_02: &[Lugar] = &[sin_ecp(0), sin_ecp(2)];
const UNO_23: &[Lugar] = &[lugar(2, 3)];
const UNO_34: &[Lugar] = &[lugar(3, 4)];
const DOS_2345: &[Lugar] = &[lugar(2, 3), lugar(4, 5)];
const DOS_0134: &[Lugar] = &[lugar(0, 1), lugar(3, 4)];
const UNO_12: &[Lugar] = &[lugar(1, 2)];
const UNO_45: &[Lugar] = &[lugar(4, 5)];
const DOS_1234: &[Lugar] = &[lugar(1, 2), lugar(3, 4)];
const PAR_24: &[Lugar] = &[sin_ecp(2), sin_ecp(4)];
const PAR_45: &[Lugar] = &[sin_ecp(4), sin_ecp(5)];
const SYBA_DOS: &[Lugar] = &[fijo(0x78), fijo(0x178)];
const SYBA_UNO: &[Lugar] = &[fijo(0x78)];

const TARJETAS: &[Tarjeta] = &[
    // Oxford.
    oxford(0x9523, OXFORD_952),
    oxford(0x9513, OXFORD_954),
    oxford(0x8403, OXFORD_952),
    oxford(0xc000, OXFORD_952),
    oxford(0xc004, OXFORD_952),
    oxford(0xc100, OXFORD_952),
    oxford(0xc104, OXFORD_952),
    oxford(0xc110, OXFORD_952),
    oxford(0xc114, OXFORD_952),
    oxford(0xc118, OXFORD_952),
    oxford(0xc11c, OXFORD_952),
    // Brainboxes.
    puertos(Regla::pci(BRAINBOXES, 0x402a), UNO_01),
    puertos(Regla::pci(BRAINBOXES, 0x401c), UNO_01),
    puertos(Regla::pci(BRAINBOXES, 0x401f), UNO_01),
    puertos(Regla::pci(BRAINBOXES, 0x4007), UNO_0),
    puertos(Regla::pci(BRAINBOXES, 0x0be1), PAR_3),
    puertos(Regla::pci(BRAINBOXES, 0x0be2), PAR_3),
    // SIIG.
    puertos(Regla::pci(SIIG, 0x1020), UNO_23),
    puertos(Regla::pci(SIIG, 0x1021), DOS_2345),
    puertos(Regla::pci(SIIG, 0x2020), UNO_01),
    puertos(Regla::pci(SIIG, 0x2021), DOS_0123),
    // Lava.
    puertos(Regla::pci(LAVA, 0x8000), UNO_0),
    puertos(Regla::pci(LAVA, 0x8002), UNO_0),
    puertos(Regla::pci(LAVA, 0x8003), UNO_0),
    puertos(Regla::pci(LAVA, 0x8800), UNO_0),
    // Syba: en sitios fijos dentro de una ventana.
    puertos(Regla::pci(SYBA, 0x0782), SYBA_DOS),
    puertos(Regla::pci(SYBA, 0x0783), SYBA_UNO),
    // Titan, AVLab, Mobility, Aladdin, Quatech, ASIX.
    puertos(Regla::pci(TITAN, 0x8001), PAR_3),
    puertos(Regla::pci(AVLAB, 0x2120), UNO_01),
    puertos(Regla::pci(AVLAB, 0x2121), DOS_0123),
    puertos(Regla::pci(0x14f2, 0x0121), UNO_01),
    puertos(Regla::pci(0x416c, 0x0100), UNO_0),
    puertos(Regla::pci(0x135c, 0x0278), UNO_01),
    puertos(Regla::pci(0x125b, 0x9100).subsistema(NETMOS_SUB, 0x2000), UNO_01),
    // WCH.
    puertos(Regla::pci(WCHIC, 0x3050), PAR_2),
    mezcla(Regla::pci(WCHIC, 0x3250), PAR_2, Forma::Seguidos { bar: 0, primero: 0xc0, cuantos: 2 }),
    mezcla(Regla::pci(WCHCN, 0x5053), PAR_1, Forma::PorBar(&[0])),
    mezcla(Regla::pci(WCHCN, 0x7053), PAR_2, Forma::PorBar(&[0, 1])),
    // MosChip / NetMos: solo paralelo.
    puertos(Regla::pci(NETMOS, 0x9705), UNO_0),
    puertos(Regla::pci(NETMOS, 0x9715), DOS_0123),
    puertos(Regla::pci(NETMOS, 0x9755), DOS_0123),
    puertos(Regla::pci(NETMOS, 0x9805), UNO_01),
    puertos(Regla::pci(NETMOS, 0x9815), DOS_0123),
    puertos(Regla::pci(NETMOS, 0x9900).subsistema(NETMOS_SUB, 0x2000), UNO_0),
    puertos(Regla::pci(NETMOS, 0x9900).subsistema(NETMOS_SUB, 0x3020), DOS_0134),
    puertos(Regla::pci(NETMOS, 0x9901).subsistema(NETMOS_SUB, 0x2000), UNO_0),
    puertos(Regla::pci(NETMOS, 0x9912).subsistema(NETMOS_SUB, 0x2000), UNO_01),
    puertos(Regla::pci(NETMOS, 0x9865).subsistema(NETMOS_SUB, 0x1000).clase_pci(0x07, 0x01), UNO_0),
    puertos(Regla::pci(NETMOS, 0x9865).subsistema(NETMOS_SUB, 0x2000), UNO_0),
    // MosChip / NetMos: paralelo y serie.
    netmos(0x9735, PAR_2, 0),
    netmos(0x9745, PAR_2, 0),
    netmos(0x9835, PAR_2, 0),
    netmos(0x9845, PAR_2, 0),
    netmos(0x9855, PAR_0, 2),
    mezcla(Regla::pci(NETMOS, 0x9855).subsistema(0x1000, 0x0020), PAR_02, Forma::PorBar(&[4])),
    mezcla(Regla::pci(NETMOS, 0x9855).subsistema(0x1000, 0x0022), PAR_02, Forma::PorBar(&[4, 5])),
    mezcla(Regla::pci(NETMOS, 0x9900).subsistema(NETMOS_SUB, 0x3011), UNO_34, Forma::PorBar(&[0])),
    mezcla(Regla::pci(NETMOS, 0x9900).subsistema(NETMOS_SUB, 0x3012), UNO_34, Forma::PorBar(&[0])),
    // Titan con serie.
    mezcla_a(921_600, Regla::pci(TITAN, 0x8011), PAR_3, Forma::PorBar(&[1])),
    mezcla_a(921_600, Regla::pci(TITAN, 0x8021), PAR_3, Forma::PorBar(&[1, 2])),
    // AVLab con serie.
    mezcla(Regla::pci(AVLAB, 0x2110), UNO_12, Forma::PorBar(&[0])),
    mezcla(Regla::pci(AVLAB, 0x2111), UNO_12, Forma::PorBar(&[0])),
    mezcla(Regla::pci(AVLAB, 0x2112), UNO_12, Forma::PorBar(&[0])),
    mezcla(Regla::pci(AVLAB, 0x2140), DOS_1234, Forma::PorBar(&[0])),
    mezcla(Regla::pci(AVLAB, 0x2141), DOS_1234, Forma::PorBar(&[0])),
    mezcla(Regla::pci(AVLAB, 0x2142), DOS_1234, Forma::PorBar(&[0])),
    mezcla(Regla::pci(AVLAB, 0x2160), UNO_23, Forma::PorBar(&[0, 1])),
    mezcla(Regla::pci(AVLAB, 0x2161), UNO_23, Forma::PorBar(&[0, 1])),
    mezcla(Regla::pci(AVLAB, 0x2162), UNO_23, Forma::PorBar(&[0, 1])),
    // SIIG con serie: 1S1P, 2S1P y 2P1S en sus tres variantes de chip. De los
    // 2S1P se ofrece un puerto serie.
    mezcla_a(460_800, Regla::pci(SIIG, 0x1010), UNO_34, Forma::PorBar(&[2])),
    mezcla_a(460_800, Regla::pci(SIIG, 0x1011), UNO_34, Forma::PorBar(&[2])),
    mezcla_a(460_800, Regla::pci(SIIG, 0x1012), UNO_34, Forma::PorBar(&[2])),
    mezcla_a(921_600, Regla::pci(SIIG, 0x1034), UNO_45, Forma::PorBar(&[2])),
    mezcla_a(921_600, Regla::pci(SIIG, 0x1035), UNO_45, Forma::PorBar(&[2])),
    mezcla_a(921_600, Regla::pci(SIIG, 0x1036), UNO_45, Forma::PorBar(&[2])),
    mezcla_a(921_600, Regla::pci(SIIG, 0x2040), DOS_1234, Forma::PorBar(&[0])),
    mezcla_a(921_600, Regla::pci(SIIG, 0x2041), DOS_1234, Forma::PorBar(&[0])),
    mezcla_a(921_600, Regla::pci(SIIG, 0x2042), DOS_1234, Forma::PorBar(&[0])),
    mezcla_a(921_600, Regla::pci(SIIG, 0x2010), UNO_23, Forma::PorBar(&[0])),
    mezcla_a(921_600, Regla::pci(SIIG, 0x2011), UNO_12, Forma::PorBar(&[0])),
    mezcla_a(921_600, Regla::pci(SIIG, 0x2012), UNO_12, Forma::PorBar(&[0])),
    mezcla_a(921_600, Regla::pci(SIIG, 0x2060), UNO_23, Forma::PorBar(&[0])),
    mezcla_a(921_600, Regla::pci(SIIG, 0x2061), UNO_23, Forma::PorBar(&[0])),
    mezcla_a(921_600, Regla::pci(SIIG, 0x2062), UNO_23, Forma::PorBar(&[0])),
    // Timedia con serie y paralelo.
    timedia(0x4078, PAR_2),
    timedia(0x5078, PAR_2),
    timedia(0x4079, UNO_23),
    timedia(0x5079, UNO_23),
    timedia(0x6079, UNO_23),
    timedia(0x7079, UNO_23),
    timedia(0x8079, UNO_23),
    timedia(0x9079, UNO_23),
    timedia(0xa079, UNO_23),
    timedia(0xb079, UNO_23),
    timedia(0xc079, UNO_23),
    timedia(0xd079, UNO_23),
    timedia(0x4085, PAR_24),
    timedia(0x5085, PAR_24),
    timedia(0x4088, DOS_2345),
    timedia(0x4089, DOS_2345),
    timedia(0x4095, DOS_2345),
    timedia(0x4096, DOS_2345),
    // Timedia solo paralelo, y la Exsys sobre PLX 9050.
    timedia_par(0x0101, PAR_0),
    timedia_par(0x0102, PAR_02),
    timedia_par(0x0103, UNO_01),
    timedia_par(0x0104, DOS_0123),
    timedia_par(0x9018, DOS_0123),
    puertos(Regla::pci(0x10b5, 0x9050).subsistema(0xd84d, 0x4014), PAR_45),
    // Sunix.
    puertos(Regla::pci(SUNIX, 0x1999).subsistema(SUNIX, 0x0100), UNO_12),
    sunix(0x0101, 1),
    sunix(0x0102, 2),
    sunix(0x0104, 4),
    // Brainboxes con serie.
    mezcla_a(921_600, Regla::pci(BRAINBOXES, 0x4100), PAR_3, Forma::Seguidos { bar: 2, primero: 0, cuantos: 5 }),
    brainboxes(0x0bc1, 2, 115_200),
    brainboxes(0x0bc2, 2, 115_200),
    brainboxes(0x0861, 2, 115_200),
    brainboxes(0x0862, 2, 115_200),
    brainboxes(0x0863, 2, 115_200),
    brainboxes(0x0981, 2, 115_200),
    brainboxes(0x0982, 2, 115_200),
    brainboxes(0x0e61, 4, 115_200),
    brainboxes(0x0da0, 1, 115_200),
    brainboxes(0x402c, 4, 921_600),
];

const CUANTAS: usize = TARJETAS.len();
/// Las del final: cualquier puerto paralelo PCI y los dos identificadores del ACPI.
const DEMAS: usize = 3;

const fn reglas() -> [Regla; CUANTAS + DEMAS] {
    let mut r = [Regla::VACIA; CUANTAS + DEMAS];
    let mut i = 0;
    while i < CUANTAS {
        r[i] = TARJETAS[i].regla.dato(i as u64);
        i += 1;
    }
    r[CUANTAS] = Regla::pci_subclase(0x07, 0x01).preferencia(-100).dato(CUANTAS as u64);
    r[CUANTAS + 1] = Regla::acpi("PNP0401");
    r[CUANTAS + 2] = Regla::acpi("PNP0400");
    r
}

controlador::modulo! {
    nombre: "ctl-periferico-paralelo",
    familia: Periferico,
    reglas: &reglas(),
    firmware: &[],
    iniciar: iniciar,
}

/// El aviso de la interrupción de los puertos serie de la tarjeta.
const IRQ: u32 = 0;
/// El aviso de que se abrió un puerto serie: solo despierta al servicio.
const ABIERTO: u32 = 1;
const MIRADA_NS: i64 = 1_000_000;
const REPASO_NS: i64 = 100_000_000;
/// La velocidad base de las UART cuando la tarjeta no tiene reloj propio.
const BASE_SERIE: u32 = 115_200;
/// En este puerto no hay registros de EPP.
const PUERTO_SIN_EPP: u16 = 0x3bc;

struct Controlador {
    nombre: String,
    paralelos: Vec<Arc<Paralelo>>,
    serie: Placa,
    linea: Linea,
    pci: Option<Aparato>,
    _acpi: Option<Box<dyn AparatoAcpi>>,
    diario: Diario,
    siguiente: i64,
}

impl Controlador {
    fn quitado(&self) -> bool {
        self.pci.as_ref().is_some_and(|a| matches!(a.config_leer(0, 2), Ok(0xffff) | Err(_)))
    }
}

impl Comun for Controlador {
    fn describir(&self) -> String {
        let mut t = self.nombre.clone();
        for (i, p) in self.paralelos.iter().enumerate() {
            t.push_str(&format!("\n  puerto paralelo {}: {}", i, p.describir()));
        }
        t.push_str(&self.serie.puertos.describir());
        t
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.quitado()
    }

    fn suspender(&mut self) -> Vec<String> {
        for p in &self.paralelos {
            p.dormir();
        }
        for (_, p) in &self.serie.puertos.lista {
            p.dormir();
        }
        alloc::vec![String::from("puertos en reposo")]
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        if self.quitado() {
            return Err(Fallo::ausente("la tarjeta de puertos"));
        }
        if let Some(a) = &self.pci {
            a.bus_maestro(true).con("AparatoBusMaestro")?;
        }
        for p in &self.paralelos {
            p.despertar()?;
        }
        for (lugar, p) in &self.serie.puertos.lista {
            p.despertar().map_err(|f| f.en(&format!("volver a programar el puerto {}", lugar)))?;
        }
        self.linea.confirmar()?;
        Ok(Reanudacion::default())
    }
}

impl ControladorPeriferico for Controlador {
    fn funciones(&mut self) -> Vec<(String, Funcion)> {
        let mut v: Vec<(String, Funcion)> = self
            .paralelos
            .iter()
            .enumerate()
            .map(|(i, p)| (i.to_string(), Funcion::Paralelo(Arc::clone(p) as Arc<dyn PuertoParalelo>)))
            .collect();
        v.extend(
            self.serie
                .puertos
                .lista
                .iter()
                .map(|(l, p)| (format!("serie{}", l), Funcion::Serie(Arc::clone(p) as Arc<dyn PuertoSerial>))),
        );
        v
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Vec<CambioPeriferico> {
        if numero == IRQ {
            self.serie.puertos.atender();
            if let Err(f) = self.linea.confirmar() {
                self.diario.anotar(format!("no se pudo volver a habilitar la interrupción: {}", f));
            }
        }
        Vec::new()
    }

    fn proximo_plazo(&self) -> i64 {
        if self.serie.puertos.alguno_abierto() { self.siguiente } else { i64::MAX }
    }

    fn vencer(&mut self) -> Vec<CambioPeriferico> {
        self.serie.puertos.sondear();
        let periodo = if self.linea.hay() { REPASO_NS } else { MIRADA_NS };
        self.siguiente = monotonico().saturating_add(periodo);
        Vec::new()
    }
}

impl Drop for Controlador {
    fn drop(&mut self) {
        for p in &self.paralelos {
            p.cerrar();
            p.retirar();
        }
        for (_, p) in &self.serie.puertos.lista {
            p.cerrar();
            p.retirar();
        }
    }
}

fn sin_serie() -> Placa {
    Placa { puertos: Puertos::default(), exar: None, habilitacion: None }
}

/// Un BAR de puertos como banco de registros desde `desde`.
fn banco(aparato: &Aparato, bar: u32, desde: u16) -> Result<BancoPuertos, Fallo> {
    let p = de_bar(aparato, bar, desde.saturating_add(3))?;
    Ok(BancoPuertos { puertos: Arc::new(Mutex::new(p)), base: desde })
}

fn agregar(lista: &mut Vec<Arc<Paralelo>>, base: BancoPuertos, alto: Option<BancoPuertos>, rarezas: Rarezas, diario: &mut Diario) {
    match Paralelo::nuevo(base, alto, rarezas) {
        Some(p) => lista.push(Arc::new(p)),
        None => diario.anotar(String::from("un puerto paralelo de la lista no contesta")),
    }
}

/// Los paralelos y los serie de una tarjeta.
fn de_tarjeta(aparato: &Aparato, tarjeta: Option<&Tarjeta>, diario: &mut Diario) -> Result<(Vec<Arc<Paralelo>>, Placa), Fallo> {
    // Sin entrada en la tabla: la disposición de casi todas, BAR 0 y BAR 1.
    let (traza, rarezas, base_serie) =
        tarjeta.map_or((Traza::Puertos(UNO_01), NINGUNA, BASE_SERIE), |t| (t.traza, t.rarezas, t.base));
    let (lugares, forma) = match traza {
        Traza::Puertos(l) => (l, None),
        Traza::Mezcla { paralelos, serie } => (paralelos, Some(serie)),
        Traza::Netmos { paralelos, serie } => {
            let sub = aparato.config_leer(0x2e, 2).con("AparatoConfigLeer del subsistema")?;
            let (cuantos_p, cuantos_s) = (((sub >> 4) & 0xf) as usize, (sub & 0xf) as usize);
            let paralelos = &paralelos[..paralelos.len().min(cuantos_p)];
            const DESDE_0: &[u32] = &[0, 1, 2, 3, 4, 5];
            let desde = serie as usize;
            let bars = DESDE_0.get(desde..(desde + cuantos_s).min(DESDE_0.len())).unwrap_or(&[]);
            (paralelos, (!bars.is_empty()).then_some(Forma::PorBar(bars)))
        }
    };
    let mut paralelos = Vec::new();
    for l in lugares {
        let base = match banco(aparato, l.bar, l.desde) {
            Ok(b) => b,
            Err(f) => {
                diario.anotar(format!("el puerto paralelo del BAR {}: {}", l.bar, f));
                continue;
            }
        };
        let alto = l.alto.and_then(|b| banco(aparato, b, 0).ok());
        agregar(&mut paralelos, base, alto, rarezas, diario);
    }
    let serie = match forma {
        // Si los serie fallan, los paralelos siguen.
        Some(f) => {
            if matches!(aparato.config_leer(0, 2), Ok(v) if v == u64::from(SIIG)) {
                placa::preparar_siig(aparato, diario);
            }
            placa::armar(aparato, f, base_serie, None, diario).unwrap_or_else(|e| {
                diario.anotar(format!("los puertos serie de la tarjeta: {}", e));
                sin_serie()
            })
        }
        None => sin_serie(),
    };
    Ok((paralelos, serie))
}

/// El puerto de la placa: un rango del `_CRS` para SPP y EPP y, si está, otro
/// para ECP.
fn de_la_placa(aparato: &dyn AparatoAcpi, diario: &mut Diario) -> Result<Vec<Arc<Paralelo>>, Fallo> {
    let bases: Vec<u16> = aparato
        .recursos()?
        .iter()
        .filter_map(|r| match r {
            Recurso::Puertos { base, .. } => Some(*base),
            _ => None,
        })
        .collect();
    let abrir = |p: Box<dyn PuertosEs>| BancoPuertos { puertos: Arc::new(Mutex::new(p)), base: 0 };
    let base = abrir(comun_buses::acpi::puertos(aparato, 0)?);
    let alto = if bases.len() > 1 { Some(abrir(comun_buses::acpi::puertos(aparato, 1)?)) } else { None };
    let rarezas = Rarezas { sin_epp: bases.first() == Some(&PUERTO_SIN_EPP), ..NINGUNA };
    let mut lista = Vec::new();
    agregar(&mut lista, base, alto, rarezas, diario);
    Ok(lista)
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPeriferico>, Fallo> {
    let Contexto { nombre, aparato, dato, avisos, mut diario, .. } = contexto;
    let (paralelos, serie, linea, pci, acpi) = match aparato {
        AparatoModulo::Pci(aparato) => {
            let tarjeta = TARJETAS.get(usize::try_from(dato).unwrap_or(usize::MAX));
            let (paralelos, serie) = de_tarjeta(&aparato, tarjeta, &mut diario)?;
            let linea = if serie.puertos.lista.is_empty() {
                Linea::Ninguna
            } else {
                Linea::pci(&aparato, &avisos, IRQ, &mut diario)
            };
            (paralelos, serie, linea, Some(aparato), None)
        }
        AparatoModulo::Acpi(aparato) => {
            let paralelos = de_la_placa(&*aparato, &mut diario)?;
            (paralelos, sin_serie(), Linea::Ninguna, None, Some(aparato))
        }
        _ => return Err(Fallo::no_soportado("un puerto paralelo en un bus que no es PCI ni ACPI")),
    };
    if paralelos.is_empty() && serie.puertos.lista.is_empty() {
        return Err(Fallo::nuevo(Causa::Ausente, "no contesta ningún puerto"));
    }
    for (_, p) in &serie.puertos.lista {
        p.usar_interrupcion(linea.hay());
    }
    serie.avisar_al_abrir(&avisos, ABIERTO)?;
    diario.anotar(format!(
        "{}: {} puerto(s) paralelo y {} serie",
        nombre,
        paralelos.len(),
        serie.puertos.lista.len()
    ));
    Ok(Box::new(Controlador { nombre, paralelos, serie, linea, pci, _acpi: acpi, diario, siguiente: 0 }))
}
