//! Lo que el BIOS de video declara de una placa Fiji o Polaris para armar las
//! tablas del SMC: la tabla PowerPlay (formato de Tonga), cómo se controla cada
//! voltaje, los rangos del PLL y las patas de GPIO. Todo se comprueba: de aquí
//! salen los voltajes que se le dan al chip.

use alloc::format;
use alloc::vec::Vec;

use atom::{Atom, Imagen};
use controlador::Fallo;

const FIRMWARE_INFO: usize = 4;
const SMU_INFO: usize = 8;
const GPIO_PIN_LUT: usize = 12;
const POWERPLAY_INFO: usize = 15;
const VOLTAGE_OBJECT_INFO: usize = 32;

/// `ulPlatformCaps`.
const CAPS_VDDGFX: u32 = 1;
const CAPS_MVDD: u32 = 0x1000;
const CAPS_VDDCI: u32 = 0x8000;
/// Tipos y modos de `VoltageObjectInfo`.
const VDDC: u8 = 1;
const MVDD: u8 = 2;
const VDDCI: u8 = 4;
const VDDGFX: u8 = 5;
const POR_GPIO: u8 = 0;
const POR_SVI2: u8 = 7;
/// Las patas de `GPIO_Pin_LUT`.
const PATA_CA_CC: u8 = 60;
const PATA_VRHOT: u8 = 61;
/// Desde aquí un voltaje es un identificador de fuga (0xff01 en adelante).
pub const FUGA: u16 = 0xff00;
/// Fuera de esto, un voltaje no se cree.
const MV_MINIMO: u16 = 500;
const MV_MAXIMO: u16 = 1300;
/// El voltaje de las memorias es otro riel, más alto.
const MVDD_MAXIMO: u16 = 1700;

/// Cuántos niveles admite la tabla del SMC 7.4.
pub const NIVELES_DE_MOTOR: usize = 8;
pub const NIVELES_DE_MEMORIA: usize = 4;
pub const NIVELES_DE_ENLACE: usize = 8;
pub const NIVELES_MULTIMEDIA: usize = 8;
pub const NIVELES_DE_VOLTAJE: usize = 16;
pub const NIVELES_DE_PATRON: usize = 4;

/// Los relojes van en decenas de kHz y los voltajes en milivoltios.
#[derive(Clone, Copy, Debug)]
pub struct Motor {
    pub khz10: u32,
    pub indice: u8,
    /// Con VDDGFX aparte, lo que VDDC se separa de él (`usVddcOffset`).
    pub desfase: u16,
}

#[derive(Clone, Copy, Debug)]
pub struct Memoria {
    pub khz10: u32,
    pub indice: u8,
    pub vddci: u16,
    pub mvdd: u16,
    /// Con VDDGFX aparte, lo que este se separa de VDDC (`usVddgfxOffset`).
    pub desfase: u16,
}

#[derive(Clone, Copy, Debug)]
pub struct Voltaje {
    pub mv: u16,
    pub fuga_baja: u16,
    pub fuga_media: u16,
    pub fuga_alta: u16,
}

#[derive(Clone, Copy, Debug)]
pub struct Multimedia {
    pub indice: u8,
    pub dclk: u32,
    pub vclk: u32,
    pub eclk: u32,
    pub aclk: u32,
    pub samclk: u32,
    pub desfase: u16,
}

/// Lo que PowerTune pide: vatios, amperios y grados de la propia placa.
#[derive(Clone, Copy, Debug, Default)]
pub struct Potencia {
    pub tdp_w: u16,
    pub tdc_a: u16,
    pub tope_w: u16,
    /// El tope que Tonga deja configurar, en vatios.
    pub configurable_w: u16,
    pub fuga_baja: u16,
    pub fuga_alta: u16,
    pub temperatura: u16,
    pub punto_caliente: u16,
    /// Límites de los demás sensores, en °C: los dos circuitos de líquido, los
    /// reguladores del motor y de la memoria, y el puente PCIe. 0: no hay.
    pub otros: [u16; 5],
    /// Direcciones I²C de los sensores: líquido 1 y 2, regulador y puente.
    pub direcciones: [u8; 4],
    /// Líneas I²C de líquido, regulador y puente.
    pub lineas: [u8; 3],
}

/// Una entrada de la tabla de un voltaje que se pone por patas.
#[derive(Clone, Copy, Debug)]
pub struct Patron {
    pub mv: u16,
    pub bits: u32,
}

pub enum Control {
    /// El voltaje queda como lo puso el arranque.
    Fijo,
    Gpio { mascara: u32, patrones: Vec<Patron> },
    Svi2,
}

/// El rango del PLL del motor (`ATOM_SCLK_FCW_RANGE_ENTRY_V1`).
#[derive(Clone, Copy, Debug)]
pub struct Rango {
    pub vco: u8,
    pub divisor: u8,
    pub pcc: u16,
    pub arriba: u16,
    pub abajo: u16,
}

/// Los rangos de los Polaris cuyo BIOS no los trae.
const RANGOS_DE_FABRICA: [(u8, u8, u16, u16, u16); 8] = [
    (3, 4, 75, 160, 112),
    (1, 4, 112, 224, 160),
    (3, 3, 75, 160, 112),
    (1, 3, 112, 224, 160),
    (3, 2, 75, 160, 112),
    (1, 2, 112, 216, 160),
    (3, 1, 75, 160, 108),
    (1, 1, 112, 216, 160),
];

#[derive(Clone, Copy, Debug)]
pub struct Arranque {
    pub motor_khz10: u32,
    pub memoria_khz10: u32,
    pub vddc: u16,
    pub vddci: u16,
    pub mvdd: u16,
}

/// De qué familia es la tabla PowerPlay: cambia PowerTune y el enlace.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Familia {
    Tonga,
    Fiji,
    Polaris,
}

pub struct Placa {
    pub motor: Vec<Motor>,
    pub memoria: Vec<Memoria>,
    pub voltajes: Vec<Voltaje>,
    /// La tabla de VDDGFX de las Tonga con ese riel aparte.
    pub vddgfx: Option<Vec<Voltaje>>,
    pub multimedia: Vec<Multimedia>,
    /// El reloj del SMC de cada nivel del enlace; el primero es el de reposo.
    pub enlace: Vec<u32>,
    pub potencia: Potencia,
    pub vddc: Control,
    pub vddci: Control,
    pub mvdd: Control,
    pub rangos: [Rango; 8],
    pub riel_compartido: u8,
    pub pata_vrhot: Option<u8>,
    pub nivel_vrhot: u8,
    pub pata_ca_cc: Option<u8>,
    /// Ganancias del ventilador: borde, punto caliente, líquido, reguladores
    /// del motor y la memoria, puente y memoria apilada.
    pub ganancias: [u16; 7],
    pub arranque: Arranque,
}

fn corta(e: atom::Falla) -> Fallo {
    Fallo::protocolo(format!("BIOS de video: {}", e.texto))
}

pub(in crate::energia) struct Lector<'a>(Imagen<'a>, &'static str);

impl<'a> Lector<'a> {
    pub(in crate::energia) fn de(atom: &'a Atom, indice: usize, nombre: &'static str) -> Result<(Lector<'a>, usize), Fallo> {
        let t = atom.tabla_datos(indice).map_err(corta)?;
        Ok((Lector(Imagen(t.bytes), nombre), t.bytes.len()))
    }

    pub(in crate::energia) fn u8(&self, en: usize) -> Result<u8, Fallo> {
        self.0.u8(en).map_err(corta)
    }

    pub(in crate::energia) fn u16(&self, en: usize) -> Result<u16, Fallo> {
        self.0.u16(en).map_err(corta)
    }

    pub(in crate::energia) fn u32(&self, en: usize) -> Result<u32, Fallo> {
        self.0.u32(en).map_err(corta)
    }

    /// Dónde empieza la subtabla cuyo desplazamiento está en `en`.
    fn subtabla(&self, en: usize) -> Result<usize, Fallo> {
        match usize::from(self.u16(en)?) {
            0 => Err(Fallo::protocolo(format!("{}: falta la subtabla de {en:#x}", self.1))),
            d => Ok(d),
        }
    }

    /// Las entradas que declara una subtabla (`ucRevId`, `ucNumEntries`).
    fn entradas(&self, en: usize, maximo: usize) -> Result<usize, Fallo> {
        let n = usize::from(self.u8(en + 1)?);
        if n == 0 || n > maximo {
            return Err(Fallo::protocolo(format!("{}: una lista de {n} entradas (máximo {maximo})", self.1)));
        }
        Ok(n)
    }
}

fn reloj(khz10: u32, que: &str) -> Result<u32, Fallo> {
    // De 100 MHz a 3 GHz.
    if !(10_000..=300_000).contains(&khz10) {
        return Err(Fallo::protocolo(format!("PowerPlay: un reloj {que} de {khz10}0 kHz")));
    }
    Ok(khz10)
}

pub fn voltaje_creible(mv: u16, que: &str) -> Result<u16, Fallo> {
    hasta(mv, MV_MAXIMO, que)
}

fn hasta(mv: u16, maximo: u16, que: &str) -> Result<u16, Fallo> {
    if !(MV_MINIMO..=maximo).contains(&mv) {
        return Err(Fallo::protocolo(format!("PowerPlay: {mv} mV en {que}, fuera de {MV_MINIMO} a {maximo}")));
    }
    Ok(mv)
}

/// El objeto de `VoltageObjectInfo` de un tipo y un modo: su desplazamiento.
pub(in crate::energia) fn objeto(l: &Lector<'_>, largo: usize, tipo: u8, modo: u8) -> Result<Option<usize>, Fallo> {
    let mut en = 4;
    while en + 4 <= largo {
        let tam = usize::from(l.u16(en + 2)?);
        if tam < 4 {
            break;
        }
        if l.u8(en)? == tipo && l.u8(en + 1)? == modo {
            return Ok(Some(en));
        }
        en += tam;
    }
    Ok(None)
}

/// Cómo se controla un voltaje; `preferido` es el modo que se busca primero.
fn control(l: &Lector<'_>, largo: usize, tipo: u8, preferido: u8) -> Result<Control, Fallo> {
    let otro = if preferido == POR_GPIO { POR_SVI2 } else { POR_GPIO };
    for modo in [preferido, otro] {
        let Some(en) = objeto(l, largo, tipo, modo)? else { continue };
        if modo == POR_SVI2 {
            return Ok(Control::Svi2);
        }
        let n = usize::from(l.u8(en + 5)?);
        if n == 0 || n > 32 {
            return Err(Fallo::protocolo(format!("VoltageObjectInfo: {n} voltajes por patas")));
        }
        // La tabla del SMC admite cuatro: se quedan los más altos.
        let mut patrones = Vec::with_capacity(n);
        for i in n.saturating_sub(NIVELES_DE_PATRON)..n {
            let r = en + 12 + i * 6;
            let maximo = if tipo == MVDD { MVDD_MAXIMO } else { MV_MAXIMO };
            patrones.push(Patron { bits: l.u32(r)?, mv: hasta(l.u16(r + 4)?, maximo, "un voltaje por patas")? });
        }
        return Ok(Control::Gpio { mascara: l.u32(en + 8)?, patrones });
    }
    Ok(Control::Fijo)
}

pub(in crate::energia) fn pata(atom: &Atom, id: u8) -> Option<u8> {
    let (l, largo) = Lector::de(atom, GPIO_PIN_LUT, "GPIO_Pin_LUT").ok()?;
    (4..largo.saturating_sub(3)).step_by(4).find_map(|en| {
        (l.u8(en + 3).ok()? == id).then(|| l.u8(en + 2).ok()).flatten().filter(|&bit| bit < 32)
    })
}

fn rangos(atom: &Atom) -> ([Rango; 8], u8) {
    let de_fabrica = RANGOS_DE_FABRICA.map(|(vco, divisor, pcc, arriba, abajo)| Rango { vco, divisor, pcc, arriba, abajo });
    let leidos = || -> Option<([Rango; 8], u8)> {
        let (l, _) = Lector::de(atom, SMU_INFO, "SMU_Info").ok()?;
        let n = usize::from(l.u8(4).ok()?).min(8);
        let riel = l.u8(6).ok()?;
        let mut r = de_fabrica;
        for (i, rango) in r.iter_mut().enumerate().take(n) {
            let en = 8 + i * 12;
            *rango = Rango {
                vco: l.u8(en + 4).ok()?,
                divisor: l.u8(en + 5).ok()?,
                pcc: l.u16(en + 6).ok()?,
                arriba: l.u16(en + 8).ok()?,
                abajo: l.u16(en + 10).ok()?,
            };
        }
        Some((r, riel))
    };
    leidos().unwrap_or((de_fabrica, 0))
}

/// Una tabla de voltajes (`ATOM_Tonga_Voltage_Lookup_Table`).
fn voltajes(l: &Lector<'_>, en: usize) -> Result<Vec<Voltaje>, Fallo> {
    let mut lista = Vec::new();
    for i in 0..l.entradas(en, NIVELES_DE_VOLTAJE)? {
        let r = en + 2 + i * 8;
        lista.push(Voltaje {
            mv: l.u16(r)?,
            fuga_baja: l.u16(r + 2)?,
            fuga_media: l.u16(r + 4)?,
            fuga_alta: l.u16(r + 6)?,
        });
    }
    Ok(lista)
}

/// Lee la placa. Los identificadores de fuga quedan por resolver.
pub fn leer(atom: &Atom, familia: Familia) -> Result<Placa, Fallo> {
    let polaris = familia == Familia::Polaris;
    let (l, _) = Lector::de(atom, POWERPLAY_INFO, "PowerPlay")?;
    let capacidades = l.u32(19)?;

    let en_motor = l.subtabla(45)?;
    // Los registros de Polaris (revisión 1) llevan 4 bytes más que los de Tonga.
    let largo = if l.u8(en_motor)? < 1 { 11 } else { 15 };
    let mut motor: Vec<Motor> = Vec::new();
    for i in 0..l.entradas(en_motor, 16)? {
        let r = en_motor + 2 + i * largo;
        let khz10 = reloj(l.u32(r + 3)?, "del motor")?;
        match motor.last() {
            Some(m) if m.khz10 == khz10 => {}
            Some(m) if m.khz10 > khz10 => return Err(Fallo::protocolo("PowerPlay: los relojes del motor no suben")),
            _ => motor.push(Motor { khz10, indice: l.u8(r)?, desfase: l.u16(r + 1)? }),
        }
    }

    let en_memoria = l.subtabla(43)?;
    let mut memoria: Vec<Memoria> = Vec::new();
    for i in 0..l.entradas(en_memoria, 16)? {
        let r = en_memoria + 2 + i * 13;
        let khz10 = reloj(l.u32(r + 7)?, "de la memoria")?;
        match memoria.last() {
            Some(m) if m.khz10 == khz10 => {}
            Some(m) if m.khz10 > khz10 => return Err(Fallo::protocolo("PowerPlay: los relojes de memoria no suben")),
            _ => memoria.push(Memoria {
                khz10,
                indice: l.u8(r)?,
                vddci: l.u16(r + 1)?,
                desfase: l.u16(r + 3)?,
                mvdd: l.u16(r + 5)?,
            }),
        }
    }
    if motor.len() > NIVELES_DE_MOTOR || memoria.len() > NIVELES_DE_MEMORIA {
        return Err(Fallo::protocolo(format!(
            "PowerPlay: {} niveles del motor y {} de memoria no caben en la tabla del SMC",
            motor.len(),
            memoria.len()
        )));
    }

    let en_mm = l.subtabla(51)?;
    let mut multimedia = Vec::new();
    for i in 0..l.entradas(en_mm, NIVELES_MULTIMEDIA)? {
        let r = en_mm + 2 + i * 23;
        multimedia.push(Multimedia {
            indice: l.u8(r)?,
            dclk: l.u32(r + 3)?,
            vclk: l.u32(r + 7)?,
            eclk: l.u32(r + 11)?,
            aclk: l.u32(r + 15)?,
            samclk: l.u32(r + 19)?,
            desfase: l.u16(r + 1)?,
        });
    }

    let tabla_vddc = voltajes(&l, l.subtabla(47)?)?;

    let en_enlace = l.subtabla(61)?;
    let largo_de_enlace = if l.u8(en_enlace)? < 1 { 4 } else { 8 };
    let n = l.entradas(en_enlace, 16)?.min(motor.len() + 1).min(NIVELES_DE_ENLACE);
    let mut enlace = Vec::with_capacity(n);
    for i in 0..n {
        let r = en_enlace + 2 + i * largo_de_enlace;
        enlace.push(if largo_de_enlace == 8 { l.u32(r + 4)? } else { 0 });
    }
    if enlace.len() < 2 || polaris && enlace.iter().any(|&k| k == 0) {
        return Err(Fallo::protocolo("PowerPlay: la tabla PCIe no da los relojes del SMC"));
    }

    let p = l.subtabla(57)?;
    let revision = l.u8(p)?;
    let admitida = match familia {
        Familia::Tonga => revision < 3,
        Familia::Fiji => revision == 3,
        Familia::Polaris => revision >= 4,
    };
    if !admitida {
        return Err(Fallo::protocolo(format!("la tabla de PowerTune en la revisión {revision} no es de este chip")));
    }
    let temperatura = l.u16(p + 17)?;
    // La tabla de Tonga es más corta: no llega al punto caliente.
    let punto_caliente = if familia == Familia::Tonga { 0 } else { l.u16(p + 27)? };
    let mut potencia = Potencia {
        tdp_w: l.u16(p + 1)?,
        tdc_a: l.u16(p + 5)?,
        tope_w: l.u16(p + 15)?,
        fuga_baja: l.u16(p + 11)?,
        fuga_alta: l.u16(p + 13)?,
        temperatura: if (60..=125).contains(&temperatura) { temperatura } else { 90 },
        punto_caliente: if (60..=125).contains(&punto_caliente) { punto_caliente } else { 105 },
        ..Potencia::default()
    };
    if familia == Familia::Tonga {
        potencia.configurable_w = l.u16(p + 3)?;
        potencia.punto_caliente = 0;
    }
    if familia == Familia::Fiji {
        for (n, otro) in potencia.otros.iter_mut().enumerate() {
            *otro = l.u16(p + 29 + n * 2)?.min(150);
        }
        potencia.direcciones = [l.u8(p + 39)?, l.u8(p + 40)?, l.u8(p + 42)?, l.u8(p + 44)?];
        potencia.lineas = [l.u8(p + 41)?, l.u8(p + 43)?, l.u8(p + 45)?];
    }
    // Una tarjeta de escritorio no pasa de estos topes.
    if !(10..=400).contains(&potencia.tdp_w)
        || !(10..=400).contains(&potencia.tope_w)
        || !(10..=500).contains(&potencia.tdc_a)
    {
        return Err(Fallo::protocolo(format!(
            "PowerPlay: topes de {} W, {} W y {} A",
            potencia.tdp_w, potencia.tope_w, potencia.tdc_a
        )));
    }

    // La tabla de ventilador trae ganancias desde la revisión 8 (Fiji), y dos
    // desde la 9 (Polaris).
    let mut ganancias = [0u16; 7];
    let en_ventilador = usize::from(l.u16(37)?);
    if en_ventilador != 0 {
        let cuantas = match l.u8(en_ventilador)? {
            8 => 7,
            9.. => 2,
            _ => 0,
        };
        for (n, g) in ganancias.iter_mut().enumerate().take(cuantas) {
            *g = l.u16(en_ventilador + 29 + n * 2)?;
        }
    }
    let nivel_vrhot = match usize::from(l.u16(63)?) {
        0 => 0,
        g => l.u8(g + 1)?,
    };

    let (v, largo_v) = Lector::de(atom, VOLTAGE_OBJECT_INFO, "VoltageObjectInfo")?;
    let vddc = control(&v, largo_v, VDDC, POR_SVI2)?;
    if !matches!(vddc, Control::Svi2) {
        return Err(Fallo::no_soportado("una placa cuyo voltaje del motor no se pone por SVI2"));
    }
    let vddci = if capacidades & CAPS_VDDCI != 0 { control(&v, largo_v, VDDCI, POR_GPIO)? } else { Control::Fijo };
    let mvdd = if capacidades & CAPS_MVDD != 0 { control(&v, largo_v, MVDD, POR_GPIO)? } else { Control::Fijo };
    // VDDGFX aparte: solo si la tabla lo declara y el regulador va por SVI2.
    let vddgfx = if familia == Familia::Tonga
        && capacidades & CAPS_VDDGFX != 0
        && objeto(&v, largo_v, VDDGFX, POR_SVI2)?.is_some()
    {
        Some(voltajes(&l, l.subtabla(49)?)?)
    } else {
        None
    };

    let (f, _) = Lector::de(atom, FIRMWARE_INFO, "FirmwareInfo")?;
    let arranque = Arranque {
        motor_khz10: reloj(f.u32(8)?, "de arranque del motor")?,
        memoria_khz10: reloj(f.u32(12)?, "de arranque de la memoria")?,
        vddc: f.u16(46)?,
        vddci: f.u16(78)?,
        mvdd: f.u16(92)?,
    };

    let (rangos, riel_compartido) = rangos(atom);
    Ok(Placa {
        motor,
        memoria,
        voltajes: tabla_vddc,
        vddgfx,
        multimedia,
        enlace,
        potencia,
        vddc,
        vddci,
        mvdd,
        rangos,
        riel_compartido,
        pata_vrhot: pata(atom, PATA_VRHOT),
        nivel_vrhot,
        pata_ca_cc: pata(atom, PATA_CA_CC),
        ganancias,
        arranque,
    })
}

impl Placa {
    /// Resuelve los identificadores de fuga preguntando al BIOS los
    /// milivoltios al reloj del motor que los usa, y comprueba que todo lo que
    /// las tablas usan sea creíble.
    pub fn resolver(&mut self, mut fuga: impl FnMut(u16, u32) -> Result<u32, Fallo>) -> Result<(), Fallo> {
        for i in 0..self.voltajes.len() {
            if self.voltajes[i].mv < FUGA {
                continue;
            }
            let usado = self.motor.iter().find(|m| usize::from(m.indice) == i).map(|m| m.khz10);
            let Some(khz10) = usado else { continue };
            let mv = fuga(self.voltajes[i].mv, khz10)?;
            self.voltajes[i].mv =
                voltaje_creible(u16::try_from(mv).unwrap_or(u16::MAX), "un identificador de fuga")?;
        }
        let usados = self
            .motor
            .iter()
            .map(|m| m.indice)
            .chain(self.memoria.iter().map(|m| m.indice))
            .chain(self.multimedia.iter().map(|m| m.indice));
        for indice in usados {
            let voltaje = self
                .voltajes
                .get(usize::from(indice))
                .ok_or_else(|| Fallo::protocolo("PowerPlay: un voltaje fuera de la tabla"))?;
            voltaje_creible(voltaje.mv, "la tabla de voltajes")?;
        }
        Ok(())
    }

    /// Los milivoltios de una entrada de la tabla de voltajes (ya comprobada).
    pub fn mv(&self, indice: u8) -> u16 {
        self.voltajes.get(usize::from(indice)).map_or(0, |v| v.mv)
    }
}
