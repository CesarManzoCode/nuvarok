//! Puertos serie de placa y de tarjeta: las UART 8250, 16450, 16550A, 16650,
//! 16750, 16850 y 16950 descritas por el ACPI (`PNP0500`, `PNP0501`), y las de
//! las tarjetas PCI y PCIe (genéricas, Oxford, Exar, MosChip/NetMos, WCH,
//! Titan, SIIG, Timedia, Sunix, Brainboxes y Advantech).
//! Las tarjetas con puerto paralelo en la misma función las lleva
//! `ctl-periferico-paralelo`.
//!
//! Declaración: `docs/declaraciones/ctl-periferico-uart-pci.md`.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca as nv;
use biblioteca::interfaz::Paquete;
use comun_periferico::motor::{Banco, BancoMemoria, BancoPuertos, Puertos, Tipo, Uart, detectar};
use comun_periferico::placa::{self, Forma, Linea, Placa};
use controlador::buses::acpi::{AparatoAcpi, Recurso};
use controlador::familias::periferico::{
    CambioPeriferico, ControladorPeriferico, Funcion, Periferico, PuertoSerial,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::{AparatoModulo, Causa, Con, Contexto, Fallo, Regla};
use nv::{Aparato, Error};
use nv::sinc::Mutex;
use nv::tiempo::monotonico;

struct Tarjeta {
    regla: Regla,
    forma: Forma,
    /// La velocidad con divisor 1.
    base: u32,
    /// El chip, si la tarjeta lo dice.
    tipo: Option<Tipo>,
}

const fn tarjeta(regla: Regla, forma: Forma, base: u32) -> Tarjeta {
    Tarjeta { regla, forma, base, tipo: None }
}

const fn con_tipo(regla: Regla, forma: Forma, base: u32, tipo: Tipo) -> Tarjeta {
    Tarjeta { regla, forma, base, tipo: Some(tipo) }
}

const fn seguidos(bar: u32, primero: u32, cuantos: u8) -> Forma {
    Forma::Seguidos { bar, primero, cuantos }
}

const OXFORD: u16 = 0x1415;
const EXAR: u16 = 0x13a8;
const NETMOS: u16 = 0x9710;
/// El fabricante de subsistema de las tarjetas NetMos que dicen qué traen.
const NETMOS_SUB: u16 = 0xa000;
const WCHCN: u16 = 0x4348;
const WCHIC: u16 = 0x1c00;

const fn netmos(aparato: u16, subsistema: u16) -> Regla {
    Regla::pci(NETMOS, aparato).subsistema(NETMOS_SUB, subsistema)
}

const BAR0: Forma = Forma::PorBar(&[0]);
const BAR01: Forma = Forma::PorBar(&[0, 1]);
const BAR03: Forma = Forma::PorBar(&[0, 3]);
const BAR0A3: Forma = Forma::PorBar(&[0, 1, 2, 3]);

const TARJETAS: &[Tarjeta] = &[
    // Oxford PCI (16PCI95x).
    tarjeta(Regla::pci(OXFORD, 0x9501), seguidos(0, 0, 4), 115_200),
    tarjeta(Regla::pci(OXFORD, 0x9511), seguidos(0, 0, 32), 115_200),
    tarjeta(Regla::pci(OXFORD, 0x9521), BAR01, 921_600),
    tarjeta(Regla::pci(OXFORD, 0x9538), seguidos(2, 0, 8), 1_152_000),
    tarjeta(Regla::pci(OXFORD, 0x950b).subsistema(OXFORD, 0x0001), seguidos(0, 0, 1), 921_600),
    // Oxford PCIe (OXPCIe95x y las de Mainpine con el mismo bloque).
    con_tipo(Regla::pci_mascara(OXFORD, 0xc000, 0xf000), Forma::OxfordPcie, 15_625_000, Tipo::OxfordPcie),
    // Exar.
    con_tipo(Regla::pci(EXAR, 0x0152), Forma::Exar { v35x: false }, 921_600, Tipo::ExarXr17c),
    con_tipo(Regla::pci(EXAR, 0x0154), Forma::Exar { v35x: false }, 921_600, Tipo::ExarXr17c),
    con_tipo(Regla::pci(EXAR, 0x0158), Forma::Exar { v35x: false }, 921_600, Tipo::ExarXr17c),
    con_tipo(Regla::pci(EXAR, 0x0352), Forma::Exar { v35x: true }, 7_812_500, Tipo::ExarXr17v35x),
    con_tipo(Regla::pci(EXAR, 0x0354), Forma::Exar { v35x: true }, 7_812_500, Tipo::ExarXr17v35x),
    con_tipo(Regla::pci(EXAR, 0x0358), Forma::Exar { v35x: true }, 7_812_500, Tipo::ExarXr17v35x),
    // MosChip / NetMos solo serie.
    tarjeta(Regla::pci(NETMOS, 0x9835).subsistema(0x1014, 0x0299), BAR01, 115_200),
    tarjeta(netmos(0x9900, 0x1000), BAR0, 115_200),
    tarjeta(netmos(0x9900, 0x3002), BAR03, 115_200),
    tarjeta(netmos(0x9901, 0x1000), BAR0, 115_200),
    tarjeta(netmos(0x9904, 0x1000), BAR0, 115_200),
    tarjeta(netmos(0x9912, 0x1000), BAR0, 115_200),
    tarjeta(netmos(0x9922, 0x1000), BAR0, 115_200),
    tarjeta(netmos(0x9865, 0x1000), BAR0, 115_200),
    tarjeta(netmos(0x9865, 0x3002), BAR01, 115_200),
    tarjeta(netmos(0x9865, 0x3004), BAR0A3, 115_200),
    // ASIX AX99100.
    tarjeta(Regla::pci(0x125b, 0x9100).subsistema(NETMOS_SUB, 0x1000), BAR0, 115_200),
    // WCH.
    tarjeta(Regla::pci(WCHCN, 0x3453), BAR0A3, 115_200),
    tarjeta(Regla::pci(WCHCN, 0x5046), BAR01, 115_200),
    con_tipo(Regla::pci(WCHCN, 0x7173), BAR0A3, 115_200, Tipo::U16550A),
    con_tipo(Regla::pci(WCHIC, 0x3253), seguidos(0, 0xc0, 2), 115_200, Tipo::U16850),
    con_tipo(Regla::pci(WCHIC, 0x3470), seguidos(0, 0xc0, 4), 115_200, Tipo::U16850),
    con_tipo(Regla::pci(WCHIC, 0x3853), Forma::Ch384Ocho, 115_200, Tipo::U16850),
    // Titan.
    tarjeta(Regla::pci(TITAN, 0xa001), seguidos(0, 0, 1), 921_600),
    tarjeta(Regla::pci(TITAN, 0xa005), seguidos(0, 0, 2), 921_600),
    tarjeta(Regla::pci(TITAN, 0xa003), seguidos(0, 0, 4), 921_600),
    tarjeta(Regla::pci(TITAN, 0xa004), seguidos(0, 0, 4), 921_600),
    tarjeta(Regla::pci(TITAN, 0x8010), seguidos(1, 0, 1), 921_600),
    tarjeta(Regla::pci(TITAN, 0x8020), Forma::PorBar(&[1, 2]), 921_600),
    tarjeta(Regla::pci(TITAN, 0x8040), Forma::Lugares(TITAN_400L), 921_600),
    tarjeta(Regla::pci(TITAN, 0x8080), Forma::Lugares(TITAN_800L), 921_600),
    tarjeta(Regla::pci(TITAN, 0x8028), seguidos(4, 0, 2), 921_600),
    tarjeta(Regla::pci(TITAN, 0x8048), seguidos(4, 0, 4), 921_600),
    tarjeta(Regla::pci(TITAN, 0x8088), seguidos(4, 0, 8), 921_600),
    tarjeta(Regla::pci(TITAN, 0xa009), seguidos(0, 0, 4), 921_600),
    tarjeta(Regla::pci(TITAN, 0xa007), seguidos(0, 0, 4), 921_600),
    tarjeta(Regla::pci(TITAN, 0xa008), seguidos(0, 0, 4), 921_600),
    tarjeta(Regla::pci(TITAN, 0xa306), Forma::PorBar(&[0, 1]), 921_600),
    tarjeta(Regla::pci(TITAN, 0xa310), seguidos(0, 0, 4), 921_600),
    tarjeta(Regla::pci(TITAN, 0xa312), seguidos(0, 0, 4), 921_600),
    tarjeta(Regla::pci(TITAN, 0xa314), seguidos(0, 0, 4), 921_600),
    tarjeta(Regla::pci(TITAN, 0xa315), seguidos(0, 0, 4), 921_600),
    // Las PCIe de Titan: UART en memoria.
    tarjeta(Regla::pci(TITAN, 0xa010), titan_pcie(1), 4_000_000),
    tarjeta(Regla::pci(TITAN, 0xa012), titan_pcie(2), 4_000_000),
    tarjeta(Regla::pci(TITAN, 0xa013), titan_pcie(4), 4_000_000),
    tarjeta(Regla::pci(TITAN, 0xa014), titan_pcie(8), 4_000_000),
    tarjeta(Regla::pci(TITAN, 0xa016), titan_pcie(2), 4_000_000),
    tarjeta(Regla::pci(TITAN, 0xa017), titan_pcie(2), 4_000_000),
    // SIIG: cada grupo son sus tres variantes de chip (550, 650 y 850).
    tarjeta(Regla::pci_mascara(SIIG, 0x1000, 0xfffc), seguidos(2, 0, 1), 460_800),
    tarjeta(Regla::pci_mascara(SIIG, 0x1030, 0xfffc), Forma::PorBar(&[2, 3]), 921_600),
    tarjeta(Regla::pci_mascara(SIIG, 0x1050, 0xfffc), Forma::PorBar(&[2, 3, 4, 5]), 921_600),
    tarjeta(Regla::pci_mascara(SIIG, 0x2000, 0xfffc), seguidos(0, 0, 1), 921_600),
    tarjeta(Regla::pci_mascara(SIIG, 0x2030, 0xfffc), Forma::PorBar(&[0, 1]), 921_600),
    tarjeta(Regla::pci_mascara(SIIG, 0x2050, 0xfffc), Forma::PorBar(&[0, 1, 2, 3]), 921_600),
    tarjeta(Regla::pci_mascara(SIIG, 0x2080, 0xfffc), Forma::Lugares(SIIG_OCHO), 921_600),
    // Advantech.
    tarjeta(Regla::pci(ADVANTECH, 0x1600).subfabricante(0x1611), seguidos(0, 0, 4), 921_600),
    tarjeta(Regla::pci(ADVANTECH, 0x3620).subsistema(0x3620, 0x0001), seguidos(2, 0, 8), 921_600),
    tarjeta(Regla::pci(ADVANTECH, 0x3618).subfabricante(0x3618), seguidos(0, 0, 4), 921_600),
    tarjeta(Regla::pci(ADVANTECH, 0xf618).subfabricante(0x3618), seguidos(0, 0, 4), 921_600),
];

const MOXA: u16 = 0x1393;
const TITAN: u16 = 0x14d2;
const SIIG: u16 = 0x131f;
const ADVANTECH: u16 = 0x13fe;
const TIMEDIA: u16 = 0x1409;
const SUNIX: u16 = 0x1fd4;
const BRAINBOXES: u16 = 0x135a;

const fn titan_pcie(cuantos: u8) -> Forma {
    Forma::Memoria { bar: 0, primero: 0x1000, paso: 0x200, cuantos }
}

const TITAN_400L: &[(u32, u32)] = &[(1, 0), (2, 0), (4, 0), (4, 8)];
const TITAN_800L: &[(u32, u32)] = &[(1, 0), (2, 0), (4, 0), (4, 8), (4, 16), (4, 24), (4, 32), (4, 40)];
const SIIG_OCHO: &[(u32, u32)] = &[(0, 0), (1, 0), (2, 0), (3, 0), (4, 0), (4, 8), (4, 16), (4, 24)];
const TIMEDIA_1: &[(u32, u32)] = &[(0, 0)];
const TIMEDIA_2: &[(u32, u32)] = &[(0, 0), (0, 8)];
const TIMEDIA_4: &[(u32, u32)] = &[(0, 0), (0, 8), (1, 0), (1, 8)];
const TIMEDIA_8: &[(u32, u32)] = &[(0, 0), (0, 8), (1, 0), (1, 8), (2, 0), (3, 0), (4, 0), (5, 0)];
const SUNIX_1: &[(u32, u32)] = &[(0, 0)];
const SUNIX_2: &[(u32, u32)] = &[(0, 0), (0, 8)];
const SUNIX_4: &[(u32, u32)] = &[(0, 0), (0, 8), (0, 16), (0, 24)];
const SUNIX_8: &[(u32, u32)] = &[(0, 0), (0, 8), (0, 16), (0, 24), (1, 0), (1, 8), (1, 16), (1, 24)];
const SUNIX_16: &[(u32, u32)] = &[
    (0, 0), (0, 8), (0, 16), (0, 24),
    (1, 0), (1, 8), (1, 16), (1, 24),
    (1, 64), (1, 72), (1, 80), (1, 88),
    (1, 128), (1, 136), (1, 144), (1, 152),
];

/// Muchos modelos de una marca con la misma disposición.
struct Grupo {
    fabricante: u16,
    /// `None`: `modelos` son identificadores de aparato. Si no, todos son ese
    /// aparato y `modelos` sus subsistemas (del mismo fabricante).
    aparato: Option<u16>,
    modelos: &'static [u16],
    forma: Forma,
    base: u32,
    tipo: Option<Tipo>,
}

const fn timedia(forma: &'static [(u32, u32)], modelos: &'static [u16]) -> Grupo {
    Grupo { fabricante: TIMEDIA, aparato: Some(0x7168), modelos, forma: Forma::Lugares(forma), base: 921_600, tipo: None }
}

const fn sunix(forma: &'static [(u32, u32)], modelos: &'static [u16]) -> Grupo {
    Grupo { fabricante: SUNIX, aparato: Some(0x1999), modelos, forma: Forma::Lugares(forma), base: 921_600, tipo: None }
}

/// Las Moxa Smartio e Industio: en el BAR 2, de a 8 registros.
const fn moxa(cuantos: u8, modelos: &'static [u16]) -> Grupo {
    Grupo { fabricante: MOXA, aparato: None, modelos, forma: seguidos(2, 0, cuantos), base: 921_600, tipo: None }
}

const fn brainboxes(bar: u32, cuantos: u8, modelos: &'static [u16]) -> Grupo {
    Grupo { fabricante: BRAINBOXES, aparato: None, modelos, forma: seguidos(bar, 0, cuantos), base: 115_200, tipo: None }
}

const GRUPOS: &[Grupo] = &[
    moxa(2, &[0x1020, 0x1021, 0x1022, 0x1023, 0x1120, 0x1320, 0x1321]),
    moxa(4, &[0x1040, 0x1041, 0x1042, 0x1043, 0x1044, 0x1140, 0x1141, 0x1142, 0x1143, 0x1340, 0x1341]),
    moxa(8, &[0x0001, 0x1080, 0x1180, 0x1181, 0x1380, 0x1680, 0x1681, 0x1682]),
    // Timedia: las de solo serie (las que además traen paralelo son de
    // `ctl-periferico-paralelo`).
    timedia(TIMEDIA_1, &[0x4025, 0x4027, 0x4028, 0x5025, 0x5027]),
    timedia(TIMEDIA_2, &[0x0002, 0x4036, 0x4037, 0x4038, 0x5037, 0x8137, 0x8138, 0x8237, 0x8238, 0x9137, 0x9138, 0x9237, 0x9238]),
    timedia(
        TIMEDIA_4,
        &[
            0x4055, 0x4056, 0x5056, 0x8156, 0x8157, 0x8256, 0x8257, 0x9056, 0x9156, 0x9157, 0x9158, 0x9159, 0x9256, 0x9257,
            0xa056, 0xa157, 0xa158, 0xa159, 0xb056, 0xb157,
        ],
    ),
    timedia(TIMEDIA_8, &[0x4065, 0x4066, 0x5065, 0x5066, 0x8166, 0x9066, 0x9166, 0x9167, 0x9168, 0xa066, 0xa167, 0xa168]),
    sunix(SUNIX_1, &[0x0001]),
    sunix(SUNIX_2, &[0x0002]),
    sunix(SUNIX_4, &[0x0004, 0x0084]),
    sunix(SUNIX_8, &[0x0008, 0x0088]),
    sunix(SUNIX_16, &[0x0010]),
    brainboxes(2, 1, &[0x0d60, 0x0aa1, 0x0aa2, 0x0a61]),
    brainboxes(
        2,
        2,
        &[
            0x0d80, 0x0ba1, 0x0ba2, 0x0ba3, 0x0ca1, 0x08e1, 0x08e2, 0x08e3, 0x08c1, 0x08a1, 0x08a2, 0x08a3, 0x0a81, 0x0a82,
            0x0a83, 0x09a1, 0x09a2, 0x09a3, 0x0ac1, 0x0ac2, 0x0ac3, 0x0b21, 0x0b22, 0x0b23, 0x0c01, 0x0c02, 0x0c03, 0x0c21,
            0x0c22, 0x0c23,
        ],
    ),
    brainboxes(2, 4, &[0x0dc0, 0x0841, 0x0b01, 0x0b02, 0x0c41, 0x0c42, 0x0c43, 0x0921, 0x0d41]),
    brainboxes(2, 8, &[0x0881, 0x0e41]),
    brainboxes(0, 1, &[0x4004, 0x4008]),
    brainboxes(0, 2, &[0x4005, 0x4006, 0x4009]),
    brainboxes(0, 4, &[0x4000, 0x4002]),
    // Las PCIe de Brainboxes son bloques de Oxford: dicen cuántas UART traen.
    Grupo {
        fabricante: BRAINBOXES,
        aparato: None,
        modelos: &[
            0x4027, 0x4028, 0x4029, 0x4019, 0x4016, 0x4015, 0x400a, 0x400e, 0x400c, 0x400b, 0x400f, 0x4010, 0x4011, 0x401d,
            0x4018, 0x401e, 0x4013, 0x4017, 0x4026, 0x4021,
        ],
        forma: Forma::OxfordPcie,
        base: 15_625_000,
        tipo: Some(Tipo::OxfordPcie),
    },
];

const CUANTAS: usize = TARJETAS.len();
/// Las del final: cualquier puerto serie o multiserie PCI y los dos
/// identificadores del ACPI.
const DEMAS: usize = 4;
/// El `dato` de las reglas de `GRUPOS`: esto más su lugar.
const DE_GRUPO: u64 = 1_000;

const fn en_grupos() -> usize {
    let mut n = 0;
    let mut g = 0;
    while g < GRUPOS.len() {
        n += GRUPOS[g].modelos.len();
        g += 1;
    }
    n
}

const EN_GRUPOS: usize = en_grupos();

const fn reglas() -> [Regla; CUANTAS + EN_GRUPOS + DEMAS] {
    let mut r = [Regla::VACIA; CUANTAS + EN_GRUPOS + DEMAS];
    let mut i = 0;
    while i < CUANTAS {
        r[i] = TARJETAS[i].regla.dato(i as u64);
        i += 1;
    }
    let (mut g, mut n) = (0, CUANTAS);
    while g < GRUPOS.len() {
        let grupo = &GRUPOS[g];
        let mut k = 0;
        while k < grupo.modelos.len() {
            let regla = match grupo.aparato {
                Some(a) => Regla::pci(grupo.fabricante, a).subsistema(grupo.fabricante, grupo.modelos[k]),
                None => Regla::pci(grupo.fabricante, grupo.modelos[k]),
            };
            r[n] = regla.dato(DE_GRUPO + g as u64);
            n += 1;
            k += 1;
        }
        g += 1;
    }
    r[n] = Regla::pci_subclase(0x07, 0x00).preferencia(-100).dato(CUANTAS as u64);
    r[n + 1] = Regla::pci_subclase(0x07, 0x02).preferencia(-100).dato(CUANTAS as u64);
    r[n + 2] = Regla::acpi("PNP0501");
    r[n + 3] = Regla::acpi("PNP0500");
    r
}

controlador::modulo! {
    nombre: "ctl-periferico-uart-pci",
    familia: Periferico,
    reglas: &reglas(),
    firmware: &[],
    iniciar: iniciar,
}

/// El número del aviso de la interrupción.
const IRQ: u32 = 0;
/// El aviso de que se abrió un puerto: solo despierta al servicio.
const ABIERTO: u32 = 1;
/// Cada cuánto se miran los puertos abiertos, sin y con interrupción.
const MIRADA_NS: i64 = 1_000_000;
const REPASO_NS: i64 = 100_000_000;
/// El puerto por el que el núcleo escribe su consola.
const CONSOLA: u16 = 0x3f8;

struct Controlador {
    nombre: String,
    placa: Placa,
    linea: Linea,
    pci: Option<Aparato>,
    /// Se conserva: con él el aparato es de este módulo.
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
        format!("{} ({}){}", self.nombre, self.linea.nombre(), self.placa.puertos.describir())
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.quitado()
    }

    fn suspender(&mut self) -> Vec<String> {
        for (_, p) in &self.placa.puertos.lista {
            p.dormir();
        }
        self.placa.habilitar(false);
        alloc::vec![String::from("interrupciones de las UART apagadas")]
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        if self.quitado() {
            return Err(Fallo::ausente("la tarjeta de puertos serie"));
        }
        if let Some(a) = &self.pci {
            a.bus_maestro(true).con("AparatoBusMaestro")?;
        }
        self.placa.habilitar(true);
        for (lugar, p) in &self.placa.puertos.lista {
            p.despertar().map_err(|f| f.en(&format!("volver a programar el puerto {}", lugar)))?;
        }
        self.linea.confirmar()?;
        Ok(Reanudacion::default())
    }
}

impl ControladorPeriferico for Controlador {
    fn funciones(&mut self) -> Vec<(String, Funcion)> {
        self.placa
            .puertos
            .lista
            .iter()
            .map(|(l, p)| (l.clone(), Funcion::Serie(Arc::clone(p) as Arc<dyn PuertoSerial>)))
            .collect()
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Vec<CambioPeriferico> {
        if numero == IRQ {
            self.placa.puertos.atender();
            if let Some(r) = &self.placa.exar {
                // Borra la otra causa del chip (temporizador y pines).
                let _ = r.leer8(0x80);
            }
            if let Err(f) = self.linea.confirmar() {
                self.diario.anotar(format!("no se pudo volver a habilitar la interrupción: {}", f));
            }
        }
        Vec::new()
    }

    fn proximo_plazo(&self) -> i64 {
        if self.placa.puertos.alguno_abierto() { self.siguiente } else { i64::MAX }
    }

    fn vencer(&mut self) -> Vec<CambioPeriferico> {
        self.placa.puertos.sondear();
        let periodo = if self.linea.hay() { REPASO_NS } else { MIRADA_NS };
        self.siguiente = monotonico().saturating_add(periodo);
        Vec::new()
    }
}

impl Drop for Controlador {
    fn drop(&mut self) {
        for (_, p) in &self.placa.puertos.lista {
            p.cerrar();
            // Quien todavía lo tenga recibe que ya no está.
            p.retirar();
        }
        self.placa.habilitar(false);
    }
}

/// Un puerto de la placa, con sus puertos de E/S o su memoria en el `_CRS`.
fn de_placa(aparato: &dyn AparatoAcpi, diario: &mut Diario) -> Result<Placa, Fallo> {
    let base = aparato.recursos()?.iter().find_map(|r| match r {
        Recurso::Puertos { base, .. } => Some(*base),
        _ => None,
    });
    let banco: Box<dyn Banco> = if base.is_some() {
        // Si ya los usa otro (la consola del núcleo, casi siempre), no es una avería.
        let puertos = comun_buses::acpi::puertos(aparato, 0).map_err(|f| match f.causa {
            Causa::Sistema(Error::Ocupado) => Fallo::nuevo(Causa::NoEsSuyo, f.texto),
            _ => f,
        })?;
        if puertos.largo() < 8 {
            return Err(Fallo::protocolo(format!("{}: su rango mide {} puertos", aparato.ruta(), puertos.largo())));
        }
        Box::new(BancoPuertos { puertos: Arc::new(Mutex::new(puertos)), base: 0 })
    } else {
        // En memoria, con un byte por registro: si estuvieran más separados, la
        // detección no la encontraría.
        let registros = comun_buses::acpi::registros(aparato, 0, 16)?;
        Box::new(BancoMemoria { registros: Arc::new(registros), base: 0 })
    };
    let consola = base == Some(CONSOLA);
    let tipo = detectar(&*banco, consola)
        .ok_or_else(|| Fallo::nuevo(Causa::Ausente, format!("{}: no hay una UART en su rango", aparato.ruta())))?;
    if consola {
        diario.anotar(String::from("es la consola del núcleo: al abrirlo se guarda su programación y al cerrarlo se repone"));
    }
    let uart = Uart::nueva(banco, tipo, 115_200, consola);
    let mut lista = Puertos::default();
    lista.lista.push((String::from("0"), Arc::new(uart)));
    Ok(Placa { puertos: lista, exar: None, habilitacion: None })
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPeriferico>, Fallo> {
    let Contexto { nombre, aparato, dato, avisos, mut diario, .. } = contexto;
    let (placa, linea, pci, acpi) = match aparato {
        AparatoModulo::Pci(aparato) => {
            // La genérica es la que sigue a la última de la tabla.
            let grupo = dato.checked_sub(DE_GRUPO).and_then(|g| GRUPOS.get(usize::try_from(g).ok()?));
            let tarjeta = TARJETAS.get(usize::try_from(dato).unwrap_or(usize::MAX));
            let (forma, base, tipo) = match (grupo, tarjeta) {
                (Some(g), _) => (g.forma, g.base, g.tipo),
                (None, Some(t)) => (t.forma, t.base, t.tipo),
                (None, None) => (Forma::Generica, 115_200, None),
            };
            if matches!(aparato.config_leer(0, 2), Ok(v) if v == u64::from(SIIG)) {
                placa::preparar_siig(&aparato, &mut diario);
            }
            let placa = placa::armar(&aparato, forma, base, tipo, &mut diario)?;
            let linea = Linea::pci(&aparato, &avisos, IRQ, &mut diario);
            (placa, linea, Some(aparato), None)
        }
        AparatoModulo::Acpi(aparato) => {
            let placa = de_placa(&*aparato, &mut diario)?;
            let linea = Linea::acpi(&*aparato, &avisos, IRQ, &mut diario);
            (placa, linea, None, Some(aparato))
        }
        _ => return Err(Fallo::no_soportado("una UART en un bus que no es PCI ni ACPI")),
    };
    placa.avisar_al_abrir(&avisos, ABIERTO)?;
    armar(nombre, placa, linea, pci, acpi, diario)
}

fn armar(
    nombre: String,
    placa: Placa,
    linea: Linea,
    pci: Option<Aparato>,
    acpi: Option<Box<dyn AparatoAcpi>>,
    mut diario: Diario,
) -> Result<Box<dyn ControladorPeriferico>, Fallo> {
    if placa.puertos.lista.is_empty() {
        return Err(Fallo::nuevo(Causa::Ausente, "ningún puerto serie contesta"));
    }
    for (_, p) in &placa.puertos.lista {
        p.usar_interrupcion(linea.hay());
    }
    diario.anotar(format!("{}: {} puerto(s) serie", nombre, placa.puertos.lista.len()));
    Ok(Box::new(Controlador { nombre, placa, linea, pci, _acpi: acpi, diario, siguiente: 0 }))
}
