//! Lectura de las plantillas de recursos de ACPI (ACPI 6.5, 6.4): lo que
//! devuelven `_CRS`, `_PRS` y `_AEI`, lo que recibe `_SRS` y lo que lleva una
//! `Connection` de un campo.
//!
//! `recursos(plantilla)` recorre los descriptores sin pedir memoria. Lo que
//! viene del firmware no es confiable: un largo imposible corta el recorrido
//! con `Malformado`, y un descriptor que no se conoce sale entero como
//! `Recurso::Otro`. Lo usan el núcleo (para entregar solo lo que un aparato
//! declara) y los controladores.

/// La plantilla no tiene la forma de la especificación; `posicion` es el byte
/// donde empieza el descriptor que no sirve.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Malformado {
    pub posicion: usize,
}

/// De quién sale un recurso (ResourceSource): la ruta del aparato, tal como
/// la escribió el firmware, y el índice dentro de los suyos.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Origen<'a> {
    pub indice: u8,
    pub ruta: &'a str,
}

/// Polaridad de una interrupción.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Polaridad {
    Alta,
    Baja,
    /// Los dos flancos (solo GPIO).
    Ambas,
}

/// Cómo se dispara y se comparte una interrupción.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModoInterrupcion {
    pub flanco: bool,
    pub polaridad: Polaridad,
    pub compartida: bool,
    pub despierta: bool,
}

/// Lista de números de 16 o 32 bits dentro de la plantilla.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Numeros<'a> {
    bytes: &'a [u8],
    ancho: usize,
}

impl Numeros<'_> {
    pub fn cantidad(&self) -> usize {
        self.bytes.len() / self.ancho.max(1)
    }

    pub fn obtener(&self, i: usize) -> Option<u32> {
        let desde = i.checked_mul(self.ancho)?;
        let b = self.bytes.get(desde..desde.checked_add(self.ancho)?)?;
        Some(b.iter().rev().fold(0u32, |a, &x| (a << 8) | u32::from(x)))
    }

    pub fn iterar(&self) -> impl Iterator<Item = u32> + '_ {
        (0..self.cantidad()).filter_map(|i| self.obtener(i))
    }
}

/// Resistencia de un pin (byte de configuración de los descriptores GPIO).
pub mod resistencia {
    pub const POR_DEFECTO: u8 = 0;
    pub const ARRIBA: u8 = 1;
    pub const ABAJO: u8 = 2;
    pub const NINGUNA: u8 = 3;
}

/// Espacio de direcciones (Word, DWord, QWord o Extended).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EspacioDirecciones<'a> {
    /// 0 = memoria, 1 = E/S, 2 = números de bus, 192–255 = del fabricante.
    pub clase: u8,
    pub banderas_generales: u8,
    pub banderas_clase: u8,
    pub granularidad: u64,
    pub minimo: u64,
    pub maximo: u64,
    pub traduccion: u64,
    pub largo: u64,
    /// 16, 32 o 64 (Extended también es 64).
    pub ancho: u8,
    pub origen: Option<Origen<'a>>,
}

impl EspacioDirecciones<'_> {
    /// `true` si el aparato lo usa él mismo (bit 0 de las banderas); `false`
    /// si es una ventana que reparte a los de abajo.
    pub fn es_consumidor(&self) -> bool {
        self.banderas_generales & 1 != 0
    }
}

/// Lo propio de cada bus serie (GenericSerialBus Connection).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BusSerie {
    I2c {
        diez_bits: bool,
        velocidad_hz: u32,
        direccion: u16,
    },
    Spi {
        tres_hilos: bool,
        seleccion_alta: bool,
        velocidad_hz: u32,
        bits: u8,
        fase_segunda: bool,
        polaridad_alta: bool,
        seleccion: u16,
    },
    Uart {
        baudios: u32,
        /// Bits 1:0 control de flujo (0 ninguno, 1 RTS/CTS, 2 XON/XOFF), 3:2
        /// paradas (0 ninguna, 1 una, 2 una y media, 3 dos), 6:4 bits de datos
        /// menos 5, 7 el byte más significativo primero.
        banderas: u16,
        cola_recepcion: u16,
        cola_envio: u16,
        /// 0 ninguna, 1 par, 2 impar, 3 marca, 4 espacio.
        paridad: u8,
        /// Bit 7 RTS, 6 CTS, 5 DTR, 4 DSR, 3 RI, 2 DTD.
        lineas: u8,
    },
    Csi2 {
        /// Tipo de capa física, tal como lo da el descriptor (bits 1:0).
        capa_fisica: u8,
        puerto_local: u8,
    },
    /// Un tipo de bus que la especificación reserva o deja al fabricante.
    Otro { tipo: u8, banderas: u16 },
}

/// Un descriptor de recursos.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recurso<'a> {
    /// IRQ de ISA: máscara de líneas 0–15 (en `_CRS`, una sola).
    Irq { lineas: u16, modo: ModoInterrupcion },
    /// DMA de ISA: máscara de canales 0–7.
    Dma { canales: u8, banderas: u8 },
    DmaFija { solicitud: u16, canal: u16, ancho: u8 },
    /// Empieza una alternativa de `_PRS`; el byte es su prioridad.
    EmpiezaAlternativa { prioridad: Option<u8> },
    TerminanAlternativas,
    Puertos { minimo: u16, maximo: u16, alineacion: u8, largo: u8, decodifica_16: bool },
    PuertosFijos { base: u16, largo: u8 },
    /// Memoria de 24 o 32 bits, en bytes. Fija si `minimo == maximo`.
    Memoria { escribible: bool, minimo: u64, maximo: u64, alineacion: u64, largo: u64 },
    Espacio(EspacioDirecciones<'a>),
    /// Interrupciones globales del sistema (Extended Interrupt).
    Interrupcion { consumidor: bool, modo: ModoInterrupcion, lineas: Numeros<'a>, origen: Option<Origen<'a>> },
    RegistroGenerico { espacio: u8, ancho_bits: u8, desplazamiento_bits: u8, acceso: u8, direccion: u64 },
    /// GpioInt: pines que interrumpen. `rebote_cms` en centésimas de ms.
    GpioInterrupcion {
        modo: ModoInterrupcion,
        resistencia: u8,
        rebote_cms: u16,
        pines: Numeros<'a>,
        origen: Option<Origen<'a>>,
        fabricante: &'a [u8],
    },
    /// GpioIo: pines de entrada o salida.
    GpioEs {
        /// 0 sin restricción, 1 solo entrada, 2 solo salida, 3 conservar.
        restriccion: u8,
        compartida: bool,
        resistencia: u8,
        /// Corriente en centésimas de mA.
        corriente_cma: u16,
        rebote_cms: u16,
        pines: Numeros<'a>,
        origen: Option<Origen<'a>>,
        fabricante: &'a [u8],
    },
    Serie {
        bus: BusSerie,
        /// El aparato es el esclavo del bus (0) o quien lo gobierna (1).
        aparato_gobierna: bool,
        consumidor: bool,
        compartida: bool,
        origen: Option<Origen<'a>>,
        fabricante: &'a [u8],
    },
    FuncionPin {
        compartida: bool,
        resistencia: u8,
        funcion: u16,
        pines: Numeros<'a>,
        origen: Option<Origen<'a>>,
        fabricante: &'a [u8],
    },
    ConfiguracionPin {
        compartida: bool,
        clase: u8,
        valor: u32,
        pines: Numeros<'a>,
        origen: Option<Origen<'a>>,
        fabricante: &'a [u8],
    },
    GrupoPines { etiqueta: &'a str, pines: Numeros<'a>, fabricante: &'a [u8] },
    FuncionGrupo {
        compartida: bool,
        funcion: u16,
        etiqueta: &'a str,
        origen: Option<Origen<'a>>,
        fabricante: &'a [u8],
    },
    ConfiguracionGrupo {
        compartida: bool,
        clase: u8,
        valor: u32,
        etiqueta: &'a str,
        origen: Option<Origen<'a>>,
        fabricante: &'a [u8],
    },
    /// Reloj de entrada: `numerador / divisor` en la unidad de `banderas`.
    Reloj { banderas: u16, divisor: u16, numerador: u32, origen: Option<Origen<'a>> },
    /// Bytes propios del fabricante.
    Fabricante(&'a [u8]),
    /// Un descriptor que no se conoce, entero.
    Otro(&'a [u8]),
}

impl Recurso<'_> {
    /// `(base, largo)` si es memoria ya asignada (de `_CRS`).
    pub fn memoria(&self) -> Option<(u64, u64)> {
        match self {
            Recurso::Memoria { minimo, largo, .. } if *largo != 0 => Some((*minimo, *largo)),
            Recurso::Espacio(e) if e.clase == 0 && e.largo != 0 => {
                Some((e.minimo.checked_add(e.traduccion)?, e.largo))
            }
            _ => None,
        }
    }

    /// `(primero, cantidad)` si son puertos de E/S ya asignados.
    pub fn puertos(&self) -> Option<(u16, u32)> {
        match self {
            Recurso::Puertos { minimo, largo, .. } if *largo != 0 => Some((*minimo, u32::from(*largo))),
            Recurso::PuertosFijos { base, largo } if *largo != 0 => Some((*base, u32::from(*largo))),
            Recurso::Espacio(e) if e.clase == 1 && e.largo != 0 => {
                let base = u16::try_from(e.minimo.checked_add(e.traduccion)?).ok()?;
                let largo = u32::try_from(e.largo).ok()?;
                (u32::from(base).checked_add(largo)? <= 0x1_0000).then_some((base, largo))
            }
            _ => None,
        }
    }

    /// De qué aparato sale el recurso, si lo dice.
    pub fn origen(&self) -> Option<Origen<'_>> {
        match self {
            Recurso::Espacio(e) => e.origen,
            Recurso::Interrupcion { origen, .. }
            | Recurso::GpioInterrupcion { origen, .. }
            | Recurso::GpioEs { origen, .. }
            | Recurso::Serie { origen, .. }
            | Recurso::FuncionPin { origen, .. }
            | Recurso::ConfiguracionPin { origen, .. }
            | Recurso::FuncionGrupo { origen, .. }
            | Recurso::ConfiguracionGrupo { origen, .. }
            | Recurso::Reloj { origen, .. } => *origen,
            _ => None,
        }
    }
}

/// Los descriptores de `plantilla`, en orden, hasta la etiqueta de fin.
pub fn recursos(plantilla: &[u8]) -> Recursos<'_> {
    Recursos { plantilla, posicion: 0, terminado: false }
}

/// Recorrido de una plantilla (ver `recursos`).
#[derive(Clone, Debug)]
pub struct Recursos<'a> {
    plantilla: &'a [u8],
    posicion: usize,
    terminado: bool,
}

impl<'a> Iterator for Recursos<'a> {
    type Item = Result<Recurso<'a>, Malformado>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.terminado || self.posicion >= self.plantilla.len() {
            return None;
        }
        let inicio = self.posicion;
        let Some((descriptor, cabecera)) = cortar(self.plantilla, inicio) else {
            self.terminado = true;
            return Some(Err(Malformado { posicion: inicio }));
        };
        self.posicion = inicio + descriptor.len();
        if descriptor[0] & 0xF8 == 0x78 {
            self.terminado = true;
            return None;
        }
        match interpretar(descriptor, cabecera) {
            Some(r) => Some(Ok(r)),
            None => {
                self.terminado = true;
                Some(Err(Malformado { posicion: inicio }))
            }
        }
    }
}

/// El descriptor que empieza en `inicio`, entero, y el largo de su cabecera.
fn cortar(plantilla: &[u8], inicio: usize) -> Option<(&[u8], usize)> {
    let primero = *plantilla.get(inicio)?;
    let (cabecera, datos) = if primero & 0x80 == 0 {
        (1, usize::from(primero & 0x07))
    } else {
        let largo = plantilla.get(inicio.checked_add(1)?..inicio.checked_add(3)?)?;
        (3, usize::from(u16::from_le_bytes([largo[0], largo[1]])))
    };
    let fin = inicio.checked_add(cabecera)?.checked_add(datos)?;
    Some((plantilla.get(inicio..fin)?, cabecera))
}

fn n16(d: &[u8], i: usize) -> Option<u16> {
    let b = d.get(i..i.checked_add(2)?)?;
    Some(u16::from_le_bytes([b[0], b[1]]))
}

fn n32(d: &[u8], i: usize) -> Option<u32> {
    let b = d.get(i..i.checked_add(4)?)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn n64(d: &[u8], i: usize) -> Option<u64> {
    Some(u64::from(n32(d, i)?) | (u64::from(n32(d, i.checked_add(4)?)?) << 32))
}

/// Texto terminado en cero (o hasta el final de `d`) desde `i`.
fn texto(d: &[u8], i: usize) -> Option<&str> {
    let resto = d.get(i..)?;
    let fin = resto.iter().position(|&b| b == 0).unwrap_or(resto.len());
    core::str::from_utf8(resto.get(..fin)?).ok()
}

/// ResourceSource al final de un descriptor: índice y ruta, si vienen.
fn origen_final(d: &[u8], i: usize) -> Option<Origen<'_>> {
    let indice = *d.get(i)?;
    let ruta = texto(d, i.checked_add(1)?)?;
    (!ruta.is_empty()).then_some(Origen { indice, ruta })
}

fn origen_en(d: &[u8], indice: u8, i: u16) -> Option<Origen<'_>> {
    if i == 0 {
        return None;
    }
    let ruta = texto(d, usize::from(i))?;
    (!ruta.is_empty()).then_some(Origen { indice, ruta })
}

fn pines(d: &[u8], desde: u16, hasta: u16) -> Option<Numeros<'_>> {
    let bytes = d.get(usize::from(desde)..usize::from(hasta))?;
    Some(Numeros { bytes, ancho: 2 })
}

fn propios(d: &[u8], desde: u16, largo: u16) -> Option<&[u8]> {
    if largo == 0 {
        return Some(&[]);
    }
    let desde = usize::from(desde);
    d.get(desde..desde.checked_add(usize::from(largo))?)
}

fn modo_irq(b: u8) -> ModoInterrupcion {
    ModoInterrupcion {
        flanco: b & 0x01 != 0,
        polaridad: if b & 0x08 != 0 { Polaridad::Baja } else { Polaridad::Alta },
        compartida: b & 0x10 != 0,
        despierta: b & 0x20 != 0,
    }
}

/// `d` es el descriptor entero y `c` el largo de su cabecera. `None` si le
/// faltan bytes o un desplazamiento sale de él.
fn interpretar(d: &[u8], c: usize) -> Option<Recurso<'_>> {
    let datos = d.get(c..)?;
    if d[0] & 0x80 == 0 {
        return Some(match d[0] >> 3 {
            0x04 => Recurso::Irq {
                lineas: n16(datos, 0)?,
                // Sin byte de banderas: flanco, activa en alto, exclusiva.
                modo: modo_irq(datos.get(2).copied().unwrap_or(0x01)),
            },
            0x05 => Recurso::Dma { canales: *datos.first()?, banderas: *datos.get(1)? },
            0x06 => Recurso::EmpiezaAlternativa { prioridad: datos.first().copied() },
            0x07 => Recurso::TerminanAlternativas,
            0x08 => Recurso::Puertos {
                decodifica_16: *datos.first()? & 1 != 0,
                minimo: n16(datos, 1)?,
                maximo: n16(datos, 3)?,
                alineacion: *datos.get(5)?,
                largo: *datos.get(6)?,
            },
            0x09 => Recurso::PuertosFijos { base: n16(datos, 0)? & 0x3FF, largo: *datos.get(2)? },
            0x0A => Recurso::DmaFija { solicitud: n16(datos, 0)?, canal: n16(datos, 2)?, ancho: *datos.get(4)? },
            0x0E => Recurso::Fabricante(datos),
            _ => Recurso::Otro(d),
        });
    }
    Some(match d[0] {
        0x81 => Recurso::Memoria {
            escribible: *datos.first()? & 1 != 0,
            minimo: u64::from(n16(datos, 1)?) << 8,
            maximo: u64::from(n16(datos, 3)?) << 8,
            // 0 quiere decir 64 KiB.
            alineacion: match n16(datos, 5)? {
                0 => 0x1_0000,
                a => u64::from(a),
            },
            largo: u64::from(n16(datos, 7)?) << 8,
        },
        0x82 => Recurso::RegistroGenerico {
            espacio: *datos.first()?,
            ancho_bits: *datos.get(1)?,
            desplazamiento_bits: *datos.get(2)?,
            acceso: *datos.get(3)?,
            direccion: n64(datos, 4)?,
        },
        0x84 => Recurso::Fabricante(datos),
        0x85 => Recurso::Memoria {
            escribible: *datos.first()? & 1 != 0,
            minimo: u64::from(n32(datos, 1)?),
            maximo: u64::from(n32(datos, 5)?),
            alineacion: u64::from(n32(datos, 9)?),
            largo: u64::from(n32(datos, 13)?),
        },
        0x86 => {
            let base = u64::from(n32(datos, 1)?);
            Recurso::Memoria {
                escribible: *datos.first()? & 1 != 0,
                minimo: base,
                maximo: base,
                alineacion: 1,
                largo: u64::from(n32(datos, 5)?),
            }
        }
        0x87 => Recurso::Espacio(EspacioDirecciones {
            clase: *datos.first()?,
            banderas_generales: *datos.get(1)?,
            banderas_clase: *datos.get(2)?,
            granularidad: u64::from(n32(datos, 3)?),
            minimo: u64::from(n32(datos, 7)?),
            maximo: u64::from(n32(datos, 11)?),
            traduccion: u64::from(n32(datos, 15)?),
            largo: u64::from(n32(datos, 19)?),
            ancho: 32,
            origen: origen_final(datos, 23),
        }),
        0x88 => Recurso::Espacio(EspacioDirecciones {
            clase: *datos.first()?,
            banderas_generales: *datos.get(1)?,
            banderas_clase: *datos.get(2)?,
            granularidad: u64::from(n16(datos, 3)?),
            minimo: u64::from(n16(datos, 5)?),
            maximo: u64::from(n16(datos, 7)?),
            traduccion: u64::from(n16(datos, 9)?),
            largo: u64::from(n16(datos, 11)?),
            ancho: 16,
            origen: origen_final(datos, 13),
        }),
        0x89 => {
            let banderas = *datos.first()?;
            let fin = usize::from(*datos.get(1)?).checked_mul(4)?.checked_add(2)?;
            Recurso::Interrupcion {
                consumidor: banderas & 0x01 != 0,
                modo: ModoInterrupcion {
                    flanco: banderas & 0x02 != 0,
                    polaridad: if banderas & 0x04 != 0 { Polaridad::Baja } else { Polaridad::Alta },
                    compartida: banderas & 0x08 != 0,
                    despierta: banderas & 0x10 != 0,
                },
                lineas: Numeros { bytes: datos.get(2..fin)?, ancho: 4 },
                origen: origen_final(datos, fin),
            }
        }
        0x8A => Recurso::Espacio(EspacioDirecciones {
            clase: *datos.first()?,
            banderas_generales: *datos.get(1)?,
            banderas_clase: *datos.get(2)?,
            granularidad: n64(datos, 3)?,
            minimo: n64(datos, 11)?,
            maximo: n64(datos, 19)?,
            traduccion: n64(datos, 27)?,
            largo: n64(datos, 35)?,
            ancho: 64,
            origen: origen_final(datos, 43),
        }),
        0x8B => Recurso::Espacio(EspacioDirecciones {
            clase: *datos.first()?,
            banderas_generales: *datos.get(1)?,
            banderas_clase: *datos.get(2)?,
            granularidad: n64(datos, 5)?,
            minimo: n64(datos, 13)?,
            maximo: n64(datos, 21)?,
            traduccion: n64(datos, 29)?,
            largo: n64(datos, 37)?,
            ancho: 64,
            origen: None,
        }),
        0x8C => gpio(d)?,
        0x8D => {
            let en_fabricante = n16(d, 14)?;
            Recurso::FuncionPin {
                compartida: n16(d, 4)? & 1 != 0,
                resistencia: *d.get(6)?,
                funcion: n16(d, 7)?,
                pines: pines(d, n16(d, 9)?, n16(d, 12)?)?,
                origen: origen_en(d, *d.get(11)?, n16(d, 12)?),
                fabricante: propios(d, en_fabricante, n16(d, 16)?)?,
            }
        }
        0x8E => serie(d)?,
        0x8F => Recurso::ConfiguracionPin {
            compartida: n16(d, 4)? & 1 != 0,
            clase: *d.get(6)?,
            valor: n32(d, 7)?,
            pines: pines(d, n16(d, 11)?, n16(d, 14)?)?,
            origen: origen_en(d, *d.get(13)?, n16(d, 14)?),
            fabricante: propios(d, n16(d, 16)?, n16(d, 18)?)?,
        },
        0x90 => Recurso::GrupoPines {
            pines: pines(d, n16(d, 6)?, n16(d, 8)?)?,
            etiqueta: texto(d, usize::from(n16(d, 8)?))?,
            fabricante: propios(d, n16(d, 10)?, n16(d, 12)?)?,
        },
        0x91 => Recurso::FuncionGrupo {
            compartida: n16(d, 4)? & 1 != 0,
            funcion: n16(d, 6)?,
            origen: origen_en(d, *d.get(8)?, n16(d, 9)?),
            etiqueta: texto(d, usize::from(n16(d, 11)?))?,
            fabricante: propios(d, n16(d, 13)?, n16(d, 15)?)?,
        },
        0x92 => Recurso::ConfiguracionGrupo {
            compartida: n16(d, 4)? & 1 != 0,
            clase: *d.get(6)?,
            valor: n32(d, 7)?,
            origen: origen_en(d, *d.get(11)?, n16(d, 12)?),
            etiqueta: texto(d, usize::from(n16(d, 14)?))?,
            fabricante: propios(d, n16(d, 16)?, n16(d, 18)?)?,
        },
        0x93 => Recurso::Reloj {
            banderas: n16(d, 4)?,
            divisor: n16(d, 6)?,
            numerador: n32(d, 8)?,
            origen: origen_final(d, 12),
        },
        _ => Recurso::Otro(d),
    })
}

/// GPIO Connection (0x8C). Los desplazamientos cuentan desde el inicio del
/// descriptor; los pines van entre su tabla y el nombre del controlador.
fn gpio(d: &[u8]) -> Option<Recurso<'_>> {
    let clase = *d.get(4)?;
    let banderas = n16(d, 7)?;
    let resistencia = *d.get(9)?;
    let corriente_cma = n16(d, 10)?;
    let rebote_cms = n16(d, 12)?;
    let en_origen = n16(d, 17)?;
    let pines = pines(d, n16(d, 14)?, en_origen)?;
    let origen = origen_en(d, *d.get(16)?, en_origen);
    let fabricante = propios(d, n16(d, 19)?, n16(d, 21)?)?;
    let compartida = banderas & (1 << 3) != 0;
    Some(match clase {
        0 => Recurso::GpioInterrupcion {
            modo: ModoInterrupcion {
                flanco: banderas & 1 != 0,
                polaridad: match (banderas >> 1) & 3 {
                    0 => Polaridad::Alta,
                    1 => Polaridad::Baja,
                    2 => Polaridad::Ambas,
                    _ => return None,
                },
                compartida,
                despierta: banderas & (1 << 4) != 0,
            },
            resistencia,
            rebote_cms,
            pines,
            origen,
            fabricante,
        },
        1 => Recurso::GpioEs {
            restriccion: (banderas & 3) as u8,
            compartida,
            resistencia,
            corriente_cma,
            rebote_cms,
            pines,
            origen,
            fabricante,
        },
        _ => Recurso::Otro(d),
    })
}

/// GenericSerialBus Connection (0x8E). Los datos del tipo empiezan en el byte
/// 12; lo que sobra de ellos es del fabricante, y después va el controlador.
fn serie(d: &[u8]) -> Option<Recurso<'_>> {
    let indice = *d.get(4)?;
    let tipo = *d.get(5)?;
    let generales = *d.get(6)?;
    let banderas = n16(d, 7)?;
    let fin = usize::from(n16(d, 10)?).checked_add(12)?;
    let t = d.get(12..fin)?;
    let (bus, usados) = match tipo {
        1 => (BusSerie::I2c { diez_bits: banderas & 1 != 0, velocidad_hz: n32(t, 0)?, direccion: n16(t, 4)? }, 6),
        2 => (
            BusSerie::Spi {
                tres_hilos: banderas & 1 != 0,
                seleccion_alta: banderas & 2 != 0,
                velocidad_hz: n32(t, 0)?,
                bits: *t.get(4)?,
                fase_segunda: *t.get(5)? != 0,
                polaridad_alta: *t.get(6)? != 0,
                seleccion: n16(t, 7)?,
            },
            9,
        ),
        3 => (
            BusSerie::Uart {
                baudios: n32(t, 0)?,
                banderas,
                cola_recepcion: n16(t, 4)?,
                cola_envio: n16(t, 6)?,
                paridad: *t.get(8)?,
                lineas: *t.get(9)?,
            },
            10,
        ),
        4 => (BusSerie::Csi2 { capa_fisica: (banderas & 3) as u8, puerto_local: ((banderas >> 2) & 0x3F) as u8 }, 0),
        otro => (BusSerie::Otro { tipo: otro, banderas }, 0),
    };
    let ruta = texto(d, fin).unwrap_or("");
    Some(Recurso::Serie {
        bus,
        aparato_gobierna: generales & 1 != 0,
        consumidor: generales & 2 != 0,
        compartida: generales & 4 != 0,
        origen: (!ruta.is_empty()).then_some(Origen { indice, ruta }),
        fabricante: t.get(usados..)?,
    })
}
