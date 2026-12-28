//! La tabla `PowerPlayInfo` del BIOS de video: los estados de reloj y voltaje,
//! los límites de la placa y la curva del ventilador. Dos formatos: el de
//! PPLib (Southern y Sea Islands, Topaz y las integradas) y el de Tonga (Tonga,
//! Fiji, Polaris, Vega M). Los datos vienen del BIOS y todo se comprueba.

use alloc::format;
use alloc::vec::Vec;

use atom::{Atom, Imagen};
use controlador::Fallo;

use crate::chip::{Chip, Familia};

const POWERPLAY_INFO: usize = 15;
/// Cuántas entradas se admiten en cualquier lista de la tabla.
const MAXIMO: usize = 64;

/// Clases de un estado (`usClassification`).
const CLASE_UI: u16 = 0x0007;
const CLASE_RENDIMIENTO: u16 = 5;
const CLASE_BATERIA: u16 = 1;
/// `ulCapsAndSettings` de una clase de estado: las líneas, menos una.
const CAPACIDADES_DE_CLASE: usize = 4;
const LINEAS_DE_CLASE: u32 = 0xf8;
const CLASE_ARRANQUE: u16 = 0x0008;
const CLASE_APARTE: u16 = 0x0010 | 0x0080 | 0x0200 | 0x0400 | 0x1000;

/// Un reloj del motor y su voltaje.
#[derive(Clone, Copy, Debug, Default)]
pub struct Nivel {
    /// En decenas de kHz; 0 si la tabla no lo da aquí.
    pub khz10: u32,
    /// Milivoltios; desde 0xff00 es un identificador de fuga que resuelve el
    /// BIOS; 0 si no se sabe.
    pub mv: u16,
}

#[derive(Default)]
pub struct Estado {
    pub clase: u16,
    /// Líneas PCIe del estado, en PPLib; 0 si la tabla no las da.
    pub lineas: u8,
    pub niveles: Vec<Nivel>,
}

/// La curva del ventilador: temperaturas en centésimas de grado y ciclos en
/// centésimas de por ciento.
#[derive(Clone, Copy, Debug)]
pub struct Curva {
    pub histeresis: u32,
    pub t_min: u32,
    pub t_med: u32,
    pub t_alta: u32,
    pub ciclo_min: u32,
    pub ciclo_med: u32,
    pub ciclo_alto: u32,
    pub t_max: u32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Limites {
    pub potencia_w: Option<u16>,
    pub corriente_a: Option<u16>,
    /// Temperatura a la que hay que frenar, en °C.
    pub temperatura_max: Option<u16>,
    /// Temperatura de apagado por programa, en °C.
    pub apagado: Option<u16>,
}

#[derive(Default)]
pub struct Tablas {
    pub estados: Vec<Estado>,
    /// Voltaje por reloj de motor, en el orden de la tabla (Carrizo manda el
    /// índice).
    pub dependencia: Vec<Nivel>,
    pub limites: Limites,
    pub curva: Option<Curva>,
    pub sin_ventilador: bool,
    /// `ucType` del controlador térmico; 0 si no lo declara.
    pub controlador_termico: u8,
}

/// Los `ATOM_PP_THERMALCONTROLLER_*` que son el sensor del propio chip, que
/// mueve el ventilador por `CG_FDO` (los demás son otro integrado).
const INTERNOS: [u8; 10] = [7, 8, 12, 15, 16, 18, 20, 21, 22, 23];

impl Tablas {
    /// El ventilador lo mueve el propio chip.
    pub fn ventilador_propio(&self) -> bool {
        !self.sin_ventilador && INTERNOS.contains(&self.controlador_termico)
    }

    /// El reloj y voltaje con que arranca la placa.
    pub fn arranque(&self) -> Option<Nivel> {
        self.estados
            .iter()
            .find(|e| e.clase & CLASE_ARRANQUE != 0)
            .and_then(|e| e.niveles.iter().copied().max_by_key(|n| n.khz10))
    }

    /// Las líneas PCIe del estado de batería, si la tabla trae uno.
    pub fn lineas_de_ahorro(&self) -> Option<u8> {
        self.estados
            .iter()
            .filter(|e| e.clase & CLASE_UI == CLASE_BATERIA && e.lineas != 0)
            .map(|e| e.lineas)
            .min()
    }

    /// Los niveles de los estados de trabajo (los de máximo rendimiento si la
    /// tabla los marca), de menor a mayor y sin repetidos.
    pub fn niveles(&self) -> Vec<Nivel> {
        let de_trabajo = |e: &&Estado| e.clase & CLASE_APARTE == 0;
        let rendimiento = |e: &&Estado| e.clase & CLASE_UI == CLASE_RENDIMIENTO;
        let hay = self.estados.iter().filter(de_trabajo).any(|e| rendimiento(&e));
        let mut salida: Vec<Nivel> = self
            .estados
            .iter()
            .filter(de_trabajo)
            .filter(|e| !hay || rendimiento(e))
            .flat_map(|e| e.niveles.iter().copied())
            .filter(|n| n.khz10 != 0)
            .collect();
        salida.sort_by_key(|n| (n.khz10, n.mv));
        salida.dedup_by(|b, a| {
            let mismo = a.khz10 == b.khz10;
            if mismo {
                a.mv = a.mv.max(b.mv);
            }
            mismo
        });
        salida
    }
}

fn corta(e: atom::Falla) -> Fallo {
    Fallo::protocolo(format!("PowerPlay: {}", e.texto))
}

struct Lector<'a>(Imagen<'a>);

impl Lector<'_> {
    fn u8(&self, en: usize) -> Result<u8, Fallo> {
        self.0.u8(en).map_err(corta)
    }

    fn u16(&self, en: usize) -> Result<u16, Fallo> {
        self.0.u16(en).map_err(corta)
    }

    fn u32(&self, en: usize) -> Result<u32, Fallo> {
        self.0.u32(en).map_err(corta)
    }

    /// Un reloj de 24 bits: 16 bajos y 8 altos.
    fn u24(&self, en: usize) -> Result<u32, Fallo> {
        Ok(u32::from(self.u16(en)?) | u32::from(self.u8(en + 2)?) << 16)
    }

    /// El número de entradas de una lista, acotado.
    fn cuantas(&self, en: usize, que: &str) -> Result<usize, Fallo> {
        let n = usize::from(self.u8(en)?);
        if n > MAXIMO {
            return Err(Fallo::protocolo(format!("PowerPlay: {n} entradas de {que}")));
        }
        Ok(n)
    }
}

pub fn leer(atom: &Atom, chip: Chip) -> Result<Tablas, Fallo> {
    let t = atom.tabla_datos(POWERPLAY_INFO).map_err(corta)?;
    let l = Lector(Imagen(t.bytes));
    let de_tonga = matches!(
        chip,
        Chip::Tonga | Chip::Fiji | Chip::Polaris10 | Chip::Polaris11 | Chip::Polaris12 | Chip::VegaM
    );
    if de_tonga { leer_tonga(&l) } else { leer_pplib(&l, chip, t.formato) }
}

/// Las tablas de dependencia de PPLib: cuenta y registros de reloj y voltaje.
fn dependencia(l: &Lector<'_>, en: usize) -> Result<Vec<Nivel>, Fallo> {
    let n = l.cuantas(en, "dependencia de voltaje")?;
    (0..n)
        .map(|i| {
            let r = en + 1 + i * 5;
            Ok(Nivel { khz10: l.u24(r)?, mv: l.u16(r + 3)? })
        })
        .collect()
}

fn voltaje_para(dependencia: &[Nivel], khz10: u32) -> u16 {
    dependencia.iter().find(|d| d.khz10 >= khz10).or_else(|| dependencia.last()).map_or(0, |d| d.mv)
}

/// Los siete primeros campos de una tabla de ventilador, iguales en los dos
/// formatos, y la temperatura máxima si la trae.
fn curva(l: &Lector<'_>, en: usize, con_maxima: bool) -> Result<Option<Curva>, Fallo> {
    let c = Curva {
        histeresis: u32::from(l.u8(en + 1)?) * 100,
        t_min: u32::from(l.u16(en + 2)?),
        t_med: u32::from(l.u16(en + 4)?),
        t_alta: u32::from(l.u16(en + 6)?),
        ciclo_min: u32::from(l.u16(en + 8)?),
        ciclo_med: u32::from(l.u16(en + 10)?),
        ciclo_alto: u32::from(l.u16(en + 12)?),
        t_max: if con_maxima { u32::from(l.u16(en + 14)?) } else { 10_900 },
    };
    let creible = c.t_min < c.t_med
        && c.t_med < c.t_alta
        && c.t_alta <= 15_000
        && c.ciclo_min <= c.ciclo_med
        && c.ciclo_med <= c.ciclo_alto
        && c.ciclo_alto <= 10_000
        && c.t_max >= c.t_alta;
    Ok(creible.then_some(c))
}

fn leer_pplib(l: &Lector<'_>, chip: Chip, formato: u8) -> Result<Tablas, Fallo> {
    if formato < 6 {
        return Err(Fallo::no_soportado(&format!("PowerPlay en el formato {formato}")));
    }
    let largo = usize::from(l.u16(19)?);
    let en_estados = usize::from(l.u16(9)?);
    let en_relojes = usize::from(l.u16(11)?);
    let en_clases = usize::from(l.u16(13)?);
    let mut tablas = Tablas {
        sin_ventilador: l.u8(28)? & 0x80 != 0,
        controlador_termico: l.u8(25)?,
        ..Tablas::default()
    };

    // Carrizo y Stoney dan índices a la tabla de dependencia; Sea Islands
    // saca de ella el voltaje.
    if largo >= 56 {
        let en = usize::from(l.u16(54)?);
        if en != 0 {
            tablas.dependencia = dependencia(l, en)?;
        }
    }
    let relojes = l.cuantas(en_relojes, "relojes")?;
    let largo_de_reloj = usize::from(l.u8(en_relojes + 1)?);
    let clases = l.cuantas(en_clases, "clases de estado")?;
    let largo_de_clase = usize::from(l.u8(en_clases + 1)?);

    let nivel = |i: usize| -> Result<Nivel, Fallo> {
        if i >= relojes {
            return Err(Fallo::protocolo(format!("PowerPlay: un estado pide el reloj {i} de {relojes}")));
        }
        let r = en_relojes + 2 + i * largo_de_reloj;
        Ok(match (chip.familia(), chip.integrada()) {
            (Familia::Si, _) => Nivel { khz10: l.u24(r)?, mv: l.u16(r + 6)? },
            (Familia::Vi, true) => tablas
                .dependencia
                .get(usize::from(l.u8(r)?))
                .copied()
                .ok_or_else(|| Fallo::protocolo("PowerPlay: un índice de reloj fuera de la tabla"))?,
            (Familia::Ci, true) => Nivel { khz10: l.u24(r)?, mv: 0 },
            _ => {
                let khz10 = l.u24(r)?;
                Nivel { khz10, mv: voltaje_para(&tablas.dependencia, khz10) }
            }
        })
    };

    let estados = l.cuantas(en_estados, "estados")?;
    let mut en = en_estados + 1;
    let mut leidos = Vec::with_capacity(estados);
    for _ in 0..estados {
        let n = l.cuantas(en, "niveles de un estado")?;
        let clase = usize::from(l.u8(en + 1)?);
        if clase >= clases {
            return Err(Fallo::protocolo("PowerPlay: un estado sin clase"));
        }
        let de_la_clase = en_clases + 2 + clase * largo_de_clase;
        let lineas = if largo_de_clase >= CAPACIDADES_DE_CLASE + 4 {
            (((l.u32(de_la_clase + CAPACIDADES_DE_CLASE)? & LINEAS_DE_CLASE) >> 3) + 1) as u8
        } else {
            0
        };
        let mut estado = Estado { clase: l.u16(de_la_clase)?, lineas, niveles: Vec::with_capacity(n) };
        for i in 0..n {
            estado.niveles.push(nivel(usize::from(l.u8(en + 2 + i)?))?);
        }
        leidos.push(estado);
        en += 2 + n;
    }
    tablas.estados = leidos;

    if largo >= 46 {
        let ventilador = usize::from(l.u16(42)?);
        if ventilador != 0 {
            let con_maxima = l.u8(ventilador)? >= 2;
            tablas.curva = curva(l, ventilador, con_maxima)?;
        }
        let extension = usize::from(l.u16(44)?);
        if extension != 0 && usize::from(l.u16(extension)?) >= 22 {
            let potencia = usize::from(l.u16(extension + 20)?);
            if potencia != 0 {
                let revision = l.u8(potencia)?;
                tablas.limites.potencia_w = Some(l.u16(potencia + 1)?);
                tablas.limites.corriente_a = Some(l.u16(potencia + 5)?);
                if revision > 0 {
                    let tj = l.u16(potencia + 17)?;
                    tablas.limites.temperatura_max = (tj != 0).then_some(tj);
                }
            }
        }
    }
    if tablas.limites.temperatura_max.is_none() {
        tablas.limites.temperatura_max = tablas.curva.map(|c| (c.t_max / 100) as u16);
    }
    Ok(tablas)
}

fn leer_tonga(l: &Lector<'_>) -> Result<Tablas, Fallo> {
    let desplazamiento = |en: usize| -> Result<usize, Fallo> {
        let d = usize::from(l.u16(en)?);
        if d == 0 {
            return Err(Fallo::protocolo("PowerPlay: falta una subtabla"));
        }
        Ok(d)
    };
    let en_voltajes = desplazamiento(47)?;
    let voltajes = l.cuantas(en_voltajes + 1, "voltajes")?;
    let voltaje = |i: usize| -> Result<u16, Fallo> {
        if i >= voltajes {
            return Err(Fallo::protocolo("PowerPlay: un voltaje fuera de la tabla"));
        }
        l.u16(en_voltajes + 2 + i * 8)
    };

    // Los registros de Polaris (revisión 1 en adelante) son 4 bytes más largos.
    let en_motor = desplazamiento(45)?;
    let largo = if l.u8(en_motor)? < 1 { 11 } else { 15 };
    let mut tablas = Tablas::default();
    for i in 0..l.cuantas(en_motor + 1, "relojes del motor")? {
        let r = en_motor + 2 + i * largo;
        let base = voltaje(usize::from(l.u8(r)?))?;
        // El ajuste se suma con signo; un identificador de fuga queda igual.
        let mv = if base < 0xff00 { base.wrapping_add_signed(l.u16(r + 1)? as i16) } else { base };
        tablas.dependencia.push(Nivel { khz10: l.u32(r + 3)?, mv });
    }

    let en_estados = desplazamiento(35)?;
    for i in 0..l.cuantas(en_estados + 1, "estados")? {
        let r = en_estados + 2 + i * 20;
        let (alto, bajo) = (usize::from(l.u8(r)?), usize::from(l.u8(r + 1)?));
        let niveles = tablas.dependencia.get(bajo..=alto).map(<[Nivel]>::to_vec).unwrap_or_default();
        tablas.estados.push(Estado { clase: l.u16(r + 8)?, lineas: 0, niveles });
    }

    let ventilador = usize::from(l.u16(37)?);
    if ventilador != 0 {
        tablas.curva = curva(l, ventilador, true)?;
    }
    let controlador = usize::from(l.u16(39)?);
    if controlador != 0 {
        tablas.sin_ventilador = l.u8(controlador + 4)? & 0x80 != 0;
        tablas.controlador_termico = l.u8(controlador + 1)?;
    }
    let potencia = usize::from(l.u16(57)?);
    if potencia != 0 {
        let distinto_de_cero = |v: u16| (v != 0).then_some(v);
        tablas.limites = Limites {
            potencia_w: distinto_de_cero(l.u16(potencia + 1)?),
            corriente_a: distinto_de_cero(l.u16(potencia + 5)?),
            temperatura_max: distinto_de_cero(l.u16(potencia + 17)?),
            apagado: distinto_de_cero(l.u16(potencia + 23)?),
        };
    }
    Ok(tablas)
}
