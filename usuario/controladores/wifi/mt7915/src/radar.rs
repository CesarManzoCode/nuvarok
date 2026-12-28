//! Vigilar radares: en qué canales hace falta, los umbrales de cada región y las
//! órdenes del detector del chip, que mira los pulsos y avisa con un evento.

use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::wifi::{Canal, Region, limite};
use mediatek_wifi::bytes::Escritor;

/// El motivo del cambio de canal mientras todavía no se puede emitir en él.
pub const CAMBIO_RADAR: u8 = 5;

/// El evento extendido (y su número) con que avisan MT7615 y MT7915.
pub const EVENTO_EXTENDIDO: u8 = 0xed;
pub const EXTENDIDO_RADAR: u8 = 0x3a;
/// El evento unificado de los MT7996.
pub const UNIFICADO_RADAR: u8 = 0x11;

const RDD: u8 = 0x3a;
const UMBRALES_7615: u8 = 0x7c;
const UMBRALES_7915: u8 = 0x9d;
const UNI_RDD: u16 = 0x19;

/// Qué chip vigila: cambian los números de las órdenes y la forma de los umbrales.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Detector {
    Mt7615,
    /// `dos_radios`: el MT7915 repartido en dos bandas reparte también antenas.
    Mt7915 { antenas: bool, dos_radios: bool },
    Mt7996,
}

/// Una orden para el MCU: extendida o unificada.
pub enum Mando {
    Extendida(u8, Vec<u8>),
    Unificada(u16, Vec<u8>),
}

/// Lo que se está vigilando.
#[derive(Clone, Copy)]
pub struct Vigia {
    /// El detector (la banda del chip).
    pub rdd: u8,
    pub canal: Canal,
    /// Mientras se oye antes de usar el canal, cuándo se cumple.
    pub hasta: Option<i64>,
    /// Se vio un radar: el detector está parado hasta que se deje el canal.
    pub visto: bool,
}

/// Las regiones que sabe el chip, con el número de `Region::radar`.
pub fn hay_region(region: Option<&Region>) -> bool {
    region.is_some_and(|r| (1..=3).contains(&r.radar))
}

/// Si en ese canal hay que comprobar que no haya radares.
pub fn pide_vigilar(region: Option<&Region>, canal: &Canal) -> bool {
    hay_region(region)
        && region.is_some_and(|r| canal.de_20_mhz().iter().any(|m| r.canales.iter().any(|c| c.mhz == *m && c.limites & limite::RADAR != 0)))
}

/// La región como la numera el firmware: ETSI 0, FCC 1, Japón 2.
fn region_del_firmware(radar: u8) -> u8 {
    match radar {
        2 => 0,
        3 => 2,
        _ => 1,
    }
}

// --- Umbrales ---------------------------------------------------------------

/// Lo que distingue a un tipo de radar. Los tiempos van en µs.
#[derive(Clone, Copy)]
struct Patron {
    activo: u8,
    escalonado: u8,
    /// Pulsos por ráfaga de repetición constante.
    pulsos: (u8, u8),
    repeticiones: u8,
    /// Ancho del pulso.
    ancho: (u8, u8),
    intervalo: (u32, u32),
    rafagas: (u8, u8),
    escalonados: (u8, u8),
    repeticiones_escalonadas: u8,
    diferencia: u32,
}

const NADA: Patron = Patron {
    activo: 0,
    escalonado: 0,
    pulsos: (0, 0),
    repeticiones: 0,
    ancho: (0, 0),
    intervalo: (0, 0),
    rafagas: (0, 0),
    escalonados: (0, 0),
    repeticiones_escalonadas: 0,
    diferencia: 0,
};

/// Un patrón de repetición constante.
const fn fijo(minimo: u8, maximo: u8, ancho: u8, desde: u32, hasta: u32, rafagas: u8) -> Patron {
    Patron {
        activo: 1,
        pulsos: (minimo, maximo),
        repeticiones: 28,
        ancho: (0, ancho),
        intervalo: (desde, hasta),
        rafagas: (1, rafagas),
        ..NADA
    }
}

/// Uno de intervalos escalonados.
const fn escalonado(desde: u32, hasta: u32, minimo: u8, repeticiones: u8, diferencia: u32) -> Patron {
    Patron {
        activo: 1,
        escalonado: 1,
        ancho: (0, 14),
        intervalo: (desde, hasta),
        escalonados: (minimo, 32),
        repeticiones_escalonadas: repeticiones,
        diferencia,
        ..NADA
    }
}

/// Los patrones de una región, cada uno en su lugar de los 16 que tiene el chip.
type Lista = &'static [(u8, Patron)];

const ETSI_7615: Lista = &[
    (5, fijo(6, 32, 17, 990, 5010, 1)),
    (6, fijo(9, 32, 27, 615, 5010, 1)),
    (7, fijo(15, 32, 27, 240, 445, 1)),
    (8, fijo(12, 32, 42, 240, 510, 1)),
    (9, escalonado(2490, 3343, 12, 28, 0)),
    (10, escalonado(2490, 3343, 15, 24, 0)),
    (11, escalonado(823, 2510, 18, 28, 0)),
    (12, escalonado(823, 2510, 27, 24, 0)),
];

const FCC_7615: Lista = &[
    (0, fijo(9, 32, 13, 508, 3076, 1)),
    (1, fijo(12, 32, 17, 140, 240, 1)),
    (2, fijo(8, 32, 22, 190, 510, 1)),
    (3, fijo(6, 32, 32, 190, 510, 1)),
    (4, fijo(9, 255, 13, 323, 343, 32)),
];

const JAPON_7615: Lista = &[
    (0, fijo(8, 32, 13, 508, 3076, 1)),
    (1, fijo(12, 32, 17, 140, 240, 1)),
    (2, fijo(8, 32, 22, 190, 510, 1)),
    (3, fijo(6, 32, 32, 190, 510, 1)),
    (4, fijo(9, 32, 13, 323, 343, 32)),
    (13, fijo(8, 32, 14, 3836, 3856, 1)),
    (14, fijo(8, 32, 14, 3990, 4010, 1)),
];

const ETSI_7915: Lista = &[
    (5, fijo(6, 32, 17, 990, 5010, 1)),
    (6, fijo(9, 32, 27, 615, 5010, 1)),
    (7, fijo(15, 32, 27, 240, 445, 1)),
    (8, fijo(12, 32, 42, 240, 510, 1)),
    (9, escalonado(2490, 3343, 12, 28, 126)),
    (10, escalonado(2490, 3343, 15, 24, 126)),
    (11, escalonado(823, 2510, 18, 28, 54)),
    (12, escalonado(823, 2510, 27, 24, 54)),
];

const FCC_7915: Lista = &[
    (0, fijo(8, 32, 13, 508, 3076, 1)),
    (1, fijo(12, 32, 17, 140, 240, 1)),
    (2, fijo(8, 32, 22, 190, 510, 1)),
    (3, fijo(6, 32, 32, 190, 510, 1)),
    (4, fijo(9, 255, 13, 323, 343, 32)),
];

const JAPON_7915: Lista = &[
    (0, fijo(8, 32, 13, 508, 3076, 1)),
    (1, fijo(12, 32, 17, 140, 240, 1)),
    (2, fijo(8, 32, 22, 190, 510, 1)),
    (3, fijo(6, 32, 32, 190, 510, 1)),
    (4, fijo(9, 255, 13, 323, 343, 32)),
    (13, fijo(7, 32, 14, 3836, 3856, 1)),
    (14, fijo(6, 32, 110, 615, 5010, 1)),
    (15, Patron { activo: 1, escalonado: 1, ancho: (0, 110), intervalo: (15, 5010), escalonados: (12, 32), repeticiones_escalonadas: 28, ..NADA }),
];

/// El pulso que se toma en cuenta: ancho máximo, potencias máxima y mínima
/// (dBm) e intervalos mínimo y máximo, escalonados y constantes.
const PULSO: [i32; 7] = [110, -10, -80, 40, 5200, 128, 5200];

fn umbrales_7615(radar: u8) -> Vec<Vec<u8>> {
    let lista = match radar {
        2 => ETSI_7615,
        3 => JAPON_7615,
        _ => FCC_7615,
    };
    let mut ordenes = Vec::new();
    // Fuera de la región FCC, el patrón de pulso largo se hace imposible.
    let mut e = Escritor::nuevo();
    e.le16(1).le16(if radar == 1 { 8 } else { 500 });
    ordenes.push(e.fin());
    for i in 0..16u8 {
        let p = lista.iter().find(|x| x.0 == i).map_or(NADA, |x| x.1);
        let mut e = Escritor::nuevo();
        e.le16(2).le16(u16::from(i));
        e.u8(p.activo).u8(p.escalonado).u8(p.pulsos.0).u8(p.pulsos.1).u8(p.repeticiones).u8(p.ancho.0).u8(p.ancho.1).u8(0);
        e.le32(p.intervalo.0).le32(p.intervalo.1);
        e.u8(p.rafagas.0).u8(p.rafagas.1).u8(p.escalonados.0).u8(p.escalonados.1).u8(p.repeticiones_escalonadas).ceros(3);
        ordenes.push(e.fin());
    }
    let mut e = Escritor::nuevo();
    e.le16(3).le16(0);
    for v in PULSO {
        e.le32(v as u32);
    }
    ordenes.push(e.fin());
    ordenes
}

fn umbrales_7915(radar: u8) -> Vec<Vec<u8>> {
    let lista = match radar {
        2 => ETSI_7915,
        3 => JAPON_7915,
        _ => FCC_7915,
    };
    let mut ordenes = Vec::new();
    if radar == 1 {
        let mut e = Escritor::nuevo();
        e.le32(1).le16(8).le16(0);
        ordenes.push(e.fin());
    }
    for i in 0..16u8 {
        let p = lista.iter().find(|x| x.0 == i).map_or(NADA, |x| x.1);
        let mut e = Escritor::nuevo();
        e.le32(2).le16(u16::from(i));
        e.u8(p.activo).u8(p.escalonado).u8(p.pulsos.0).u8(p.pulsos.1).u8(p.repeticiones).u8(p.ancho.0);
        e.le32(p.intervalo.0).le32(p.intervalo.1);
        e.u8(p.ancho.1).u8(p.rafagas.0).u8(p.rafagas.1).u8(p.escalonados.0).u8(p.escalonados.1).u8(p.repeticiones_escalonadas).le16(0);
        e.le32(p.diferencia);
        ordenes.push(e.fin());
    }
    let mut e = Escritor::nuevo();
    e.le32(3);
    for v in PULSO {
        e.le32(v as u32);
    }
    ordenes.push(e.fin());
    ordenes
}

// --- Órdenes del detector ---------------------------------------------------

#[derive(Clone, Copy)]
enum Accion {
    Parar,
    Empezar,
    Modo,
    Antenas,
    OirAntes,
    FinDeOir,
    Normal,
}

fn numero(d: Detector, a: Accion) -> u8 {
    match (d, a) {
        (_, Accion::Parar) => 0,
        (_, Accion::Empezar) => 1,
        (_, Accion::Modo) => 2,
        (_, Accion::Antenas) => 30,
        (Detector::Mt7615, Accion::OirAntes) => 4,
        (Detector::Mt7615, Accion::FinDeOir) => 5,
        (Detector::Mt7615, Accion::Normal) => 6,
        (_, Accion::OirAntes) => 50,
        (_, Accion::FinDeOir) => 51,
        (_, Accion::Normal) => 52,
    }
}

fn control(d: Detector, a: Accion, rdd: u8, valor: u8) -> Mando {
    let orden = numero(d, a);
    if d == Detector::Mt7996 {
        let mut e = Escritor::nuevo();
        e.ceros(4);
        e.tlv(0, |e| {
            e.u8(orden).u8(rdd).u8(0).u8(valor).ceros(4);
        });
        Mando::Unificada(UNI_RDD, e.fin())
    } else {
        let mut e = Escritor::nuevo();
        e.u8(orden).u8(rdd).u8(0).u8(valor).ceros(4);
        Mando::Extendida(RDD, e.fin())
    }
}

/// Carga los umbrales y arranca el detector `rdd`, primero en espera (todavía no
/// se emite).
fn empezar(d: Detector, rdd: u8, radar: u8) -> Vec<Mando> {
    let mut v: Vec<Mando> = Vec::new();
    match d {
        Detector::Mt7615 => v.extend(umbrales_7615(radar).into_iter().map(|c| Mando::Extendida(UMBRALES_7615, c))),
        Detector::Mt7915 { .. } => v.extend(umbrales_7915(radar).into_iter().map(|c| Mando::Extendida(UMBRALES_7915, c))),
        // El firmware de los MT7996 trae sus propios umbrales.
        Detector::Mt7996 => {}
    }
    v.push(control(d, Accion::OirAntes, rdd, 0));
    // El MT7615 no recibe la región por aquí: la lleva en los umbrales.
    let region = if d == Detector::Mt7615 { 0 } else { region_del_firmware(radar) };
    v.push(control(d, Accion::Empezar, rdd, region));
    if let Detector::Mt7915 { antenas: true, dos_radios } = d {
        v.push(control(d, Accion::Antenas, rdd, if dos_radios { 2 } else { 0 }));
    }
    if d != Detector::Mt7996 {
        v.push(control(d, Accion::Modo, rdd, 1));
    }
    v
}

/// Se deja el canal.
fn parar(d: Detector, rdd: u8) -> Vec<Mando> {
    let mut v = Vec::new();
    v.push(control(d, Accion::Normal, rdd, 0));
    if let Detector::Mt7915 { antenas: true, dos_radios } = d {
        v.push(control(d, Accion::Antenas, rdd, if dos_radios { 2 } else { 0 }));
    }
    v.push(control(d, Accion::Parar, rdd, 0));
    v
}

// --- El estado, común a las tres generaciones -------------------------------

/// Lo que cada generación pone para vigilar.
pub trait Vigilante {
    fn detector(&self) -> Detector;
    fn vigia(&mut self) -> &mut Option<Vigia>;
    /// `Region::radar` de la región puesta.
    fn region_de_radar(&self) -> u8;
    fn orden_de_radar(&mut self, m: Mando) -> Result<(), Fallo>;
    /// El canal en que está sintonizada la banda `rdd`.
    fn canal_de_la_banda(&self, rdd: u8) -> Option<Canal>;
    /// El canal con radar en que hay un punto de acceso andando, y su banda.
    fn punto_con_radar(&self) -> Option<(u8, Canal)>;

    fn dejar_de_vigilar(&mut self) -> Result<(), Fallo> {
        let d = self.detector();
        let Some(v) = self.vigia().take().filter(|v| !v.visto) else { return Ok(()) };
        for m in parar(d, v.rdd) {
            self.orden_de_radar(m)?;
        }
        Ok(())
    }

    /// Arranca el detector; `hasta`: el plazo, si antes hay que oír.
    fn empezar_a_vigilar(&mut self, rdd: u8, canal: Canal, hasta: Option<i64>) -> Result<(), Fallo> {
        self.dejar_de_vigilar()?;
        let (d, radar) = (self.detector(), self.region_de_radar());
        *self.vigia() = Some(Vigia { rdd, canal, hasta, visto: false });
        for m in empezar(d, rdd, radar) {
            self.orden_de_radar(m)?;
        }
        if hasta.is_none() {
            self.orden_de_radar(control(d, Accion::FinDeOir, rdd, 0))?;
        }
        Ok(())
    }

    /// Lo que toca según el tiempo y dónde está la radio. Devuelve el canal que
    /// se terminó de oír sin ver nada.
    fn repasar_radar(&mut self, ahora: i64) -> Result<Option<Canal>, Fallo> {
        let actual = *self.vigia();
        if let Some(v) = actual
            && let Some(hasta) = v.hasta
        {
            if self.canal_de_la_banda(v.rdd) != Some(v.canal) {
                self.dejar_de_vigilar()?;
            } else if ahora >= hasta {
                let d = self.detector();
                if let Some(x) = self.vigia() {
                    x.hasta = None;
                }
                self.orden_de_radar(control(d, Accion::FinDeOir, v.rdd, 0))?;
                return Ok(Some(v.canal));
            }
            return Ok(None);
        }
        // Con el punto de acceso andando se vigila mientras la radio siga ahí.
        let toca = self.punto_con_radar().filter(|(rdd, c)| self.canal_de_la_banda(*rdd) == Some(*c));
        match (toca, actual) {
            (None, Some(_)) => self.dejar_de_vigilar()?,
            (Some((rdd, c)), v) if v.is_none_or(|v| v.rdd != rdd || v.canal != c) => self.empezar_a_vigilar(rdd, c, None)?,
            _ => {}
        }
        Ok(None)
    }

    /// El chip vio un radar en la banda `rdd`: dice en qué frecuencia y deja de
    /// vigilar ese canal.
    fn radar_visto(&mut self, rdd: u8) -> Option<u16> {
        let v = (*self.vigia()).filter(|v| v.rdd == rdd && !v.visto)?;
        let d = self.detector();
        for m in parar(d, rdd) {
            // Si el detector no para, el aviso al servicio sale igual.
            if self.orden_de_radar(m).is_err() {
                break;
            }
        }
        *self.vigia() = Some(Vigia { hasta: None, visto: true, ..v });
        Some(v.canal.primario)
    }
}
