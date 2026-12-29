//! Descriptores de reporte HID (HID 1.11 cap. 6.2.2): lectura de los campos de
//! entrada y decodificación de cada reporte en teclas y movimientos de ratón.
//! Sirve a cualquier combinación: un teclado y un ratón en la misma interfaz
//! (con identificadores de reporte), teclas multimedia, ratones con rueda
//! horizontal. Los dos descriptores de arranque (apéndice B) se leen con el
//! mismo código.

use alloc::vec::Vec;

/// Descriptor del teclado de arranque (HID 1.11, apéndice B.1).
pub const TECLADO_ARRANQUE: &[u8] = &[
    0x05, 0x01, 0x09, 0x06, 0xa1, 0x01, 0x05, 0x07, 0x19, 0xe0, 0x29, 0xe7, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95,
    0x08, 0x81, 0x02, 0x95, 0x01, 0x75, 0x08, 0x81, 0x01, 0x95, 0x05, 0x75, 0x01, 0x05, 0x08, 0x19, 0x01, 0x29, 0x05,
    0x91, 0x02, 0x95, 0x01, 0x75, 0x03, 0x91, 0x01, 0x95, 0x06, 0x75, 0x08, 0x15, 0x00, 0x25, 0x65, 0x05, 0x07, 0x19,
    0x00, 0x29, 0x65, 0x81, 0x00, 0xc0,
];

/// Descriptor del ratón de arranque (HID 1.11, apéndice B.2).
pub const RATON_ARRANQUE: &[u8] = &[
    0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x09, 0x01, 0xa1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29, 0x03, 0x15, 0x00, 0x25,
    0x01, 0x95, 0x03, 0x75, 0x01, 0x81, 0x02, 0x95, 0x01, 0x75, 0x05, 0x81, 0x01, 0x05, 0x01, 0x09, 0x30, 0x09, 0x31,
    0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95, 0x02, 0x81, 0x06, 0xc0, 0xc0,
];

const PAGINA_ESCRITORIO: u16 = 0x01;
const PAGINA_TECLADO: u16 = 0x07;
const PAGINA_BOTONES: u16 = 0x09;
const PAGINA_CONSUMIDOR: u16 = 0x0c;

/// Un campo de entrada de un bit o más con un uso propio.
#[derive(Clone, Copy, Debug)]
pub struct Variable {
    pub id: u8,
    pub bit: u32,
    pub bits: u8,
    pub pagina: u16,
    pub uso: u16,
    pub minimo: i32,
    pub maximo: i32,
    pub relativo: bool,
}

/// Un campo de entrada en arreglo: cada elemento dice qué uso está activo.
#[derive(Clone, Copy, Debug)]
pub struct Matriz {
    pub id: u8,
    pub bit: u32,
    pub bits: u8,
    pub cantidad: u16,
    pub pagina: u16,
    pub uso_min: u16,
    pub minimo: i32,
    pub maximo: i32,
}

/// Lo que se entiende de un descriptor de reporte.
#[derive(Clone, Debug, Default)]
pub struct Descriptor {
    pub variables: Vec<Variable>,
    pub matrices: Vec<Matriz>,
    /// Los reportes llevan un byte de identificador al comienzo.
    pub con_ids: bool,
    /// Bytes del reporte de entrada más largo (con su identificador).
    pub largo_maximo: usize,
    /// Aplicaciones de nivel superior: (página, uso).
    pub aplicaciones: Vec<(u16, u16)>,
    /// Los LED de los informes de salida: (número de informe, bit, uso).
    pub luces: Vec<(u8, u32, u16)>,
    /// Bits de cada informe de salida.
    salidas: Vec<(u8, u32)>,
}

/// Lo que dice un reporte.
#[derive(Clone, Debug, Default)]
pub struct Lectura {
    pub id: u8,
    /// El reporte trae campos de teclado o de control del consumidor.
    pub tiene_teclas: bool,
    /// Usos activos: (página, uso), sin repetir.
    pub teclas: Vec<(u16, u16)>,
    /// Bits de modificadores (`usb::modificador`).
    pub modificadores: u8,
    /// El reporte trae campos de ratón.
    pub tiene_raton: bool,
    pub x: i32,
    pub y: i32,
    pub rueda: i32,
    pub rueda_h: i32,
    pub botones: u32,
}

#[derive(Clone, Copy, Default)]
struct Global {
    pagina: u16,
    minimo: i32,
    maximo: i32,
    tamano: u32,
    cantidad: u32,
    id: u8,
}

#[derive(Default)]
struct Local {
    usos: Vec<u32>,
    uso_min: Option<u32>,
    uso_max: Option<u32>,
}

fn con_signo(valor: u32, bytes: usize) -> i32 {
    match bytes {
        1 => i32::from(valor as u8 as i8),
        2 => i32::from(valor as u16 as i16),
        _ => valor as i32,
    }
}

/// Lee un campo de `bits` bits desde el bit `bit` (little endian). Los bits
/// que faltan se leen como 0.
pub fn leer_bits(datos: &[u8], bit: u32, bits: u8) -> u32 {
    let mut valor = 0u32;
    for i in 0..u32::from(bits.min(32)) {
        let posicion = bit + i;
        let byte = datos.get((posicion / 8) as usize).copied().unwrap_or(0);
        if byte >> (posicion % 8) & 1 != 0 {
            valor |= 1 << i;
        }
    }
    valor
}

fn leer_con_signo(datos: &[u8], bit: u32, bits: u8) -> i32 {
    let bruto = leer_bits(datos, bit, bits);
    if bits == 0 || bits >= 32 {
        return bruto as i32;
    }
    if bruto & (1 << (bits - 1)) != 0 { (bruto | (u32::MAX << bits)) as i32 } else { bruto as i32 }
}

/// Lee un descriptor de reporte. `None` si está mal formado o no tiene ningún
/// campo de entrada.
pub fn parsear(bytes: &[u8]) -> Option<Descriptor> {
    let mut d = Descriptor::default();
    let mut global = Global::default();
    let mut pila: Vec<Global> = Vec::new();
    let mut local = Local::default();
    // Bits ya usados por cada identificador de reporte.
    let mut desplazamientos: Vec<(u8, u32)> = Vec::new();
    let mut profundidad = 0u32;
    let mut pos = 0usize;
    while pos < bytes.len() {
        let prefijo = bytes[pos];
        pos += 1;
        if prefijo == 0xfe {
            // Elemento largo: se salta.
            let largo = usize::from(*bytes.get(pos)?);
            pos += 2 + largo;
            continue;
        }
        let largo = match prefijo & 3 {
            3 => 4,
            n => usize::from(n),
        };
        let datos = bytes.get(pos..pos + largo)?;
        pos += largo;
        let mut sin_signo = 0u32;
        for (i, b) in datos.iter().enumerate() {
            sin_signo |= u32::from(*b) << (8 * i);
        }
        let valor = con_signo(sin_signo, largo);
        let etiqueta = prefijo >> 4;
        match (prefijo >> 2) & 3 {
            // Principal.
            0 => {
                match etiqueta {
                    0x8 => {
                        let total = global.tamano.saturating_mul(global.cantidad);
                        let indice = match desplazamientos.iter().position(|(i, _)| *i == global.id) {
                            Some(i) => i,
                            None => {
                                desplazamientos.push((global.id, 0));
                                desplazamientos.len() - 1
                            }
                        };
                        let inicio = desplazamientos[indice].1;
                        desplazamientos[indice].1 = inicio.saturating_add(total);
                        let fin_bytes = (desplazamientos[indice].1 as usize).div_ceil(8) + usize::from(d.con_ids);
                        d.largo_maximo = d.largo_maximo.max(fin_bytes);
                        if sin_signo & 1 == 0 && global.tamano > 0 && global.tamano <= 32 {
                            agregar_campo(&mut d, &global, &local, inicio, sin_signo);
                        }
                    }
                    0x9 => {
                        let i = match d.salidas.iter().position(|(i, _)| *i == global.id) {
                            Some(i) => i,
                            None => {
                                d.salidas.push((global.id, 0));
                                d.salidas.len() - 1
                            }
                        };
                        let inicio = d.salidas[i].1;
                        d.salidas[i].1 = inicio.saturating_add(global.tamano.saturating_mul(global.cantidad));
                        // Datos variables de un bit: cada uno puede ser un LED.
                        if sin_signo & 3 == 2 && global.tamano == 1 {
                            agregar_luces(&mut d, &global, &local, inicio);
                        }
                    }
                    0xa => {
                        if profundidad == 0 && sin_signo == 1 {
                            let uso = local.usos.first().copied().or(local.uso_min).unwrap_or(0);
                            let pagina = if uso > 0xffff { (uso >> 16) as u16 } else { global.pagina };
                            d.aplicaciones.push((pagina, uso as u16));
                        }
                        profundidad += 1;
                    }
                    0xc => profundidad = profundidad.saturating_sub(1),
                    _ => {}
                }
                local = Local::default();
            }
            // Global.
            1 => match etiqueta {
                0x0 => global.pagina = sin_signo as u16,
                0x1 => global.minimo = valor,
                0x2 => global.maximo = valor,
                0x7 => global.tamano = sin_signo,
                0x8 => {
                    global.id = sin_signo as u8;
                    d.con_ids = true;
                }
                0x9 => global.cantidad = sin_signo,
                0xa => pila.push(global),
                0xb => {
                    if let Some(g) = pila.pop() {
                        global = g;
                    }
                }
                _ => {}
            },
            // Local.
            2 => match etiqueta {
                0x0 => local.usos.push(if largo == 4 { sin_signo } else { sin_signo & 0xffff }),
                0x1 => local.uso_min = Some(sin_signo),
                0x2 => local.uso_max = Some(sin_signo),
                _ => {}
            },
            _ => {}
        }
    }
    if d.variables.is_empty() && d.matrices.is_empty() {
        return None;
    }
    Some(d)
}

/// La página de uso de los LED.
const PAGINA_LED: u16 = 0x08;
/// Elementos de un campo de luces que se miran como mucho.
const MAX_LUCES: u32 = 64;

fn agregar_luces(d: &mut Descriptor, global: &Global, local: &Local, inicio: u32) {
    for i in 0..global.cantidad.min(MAX_LUCES) {
        let uso = match (local.usos.get(i as usize), local.uso_min) {
            (Some(&u), _) => u,
            (None, Some(minimo)) => minimo.saturating_add(i).min(local.uso_max.unwrap_or(minimo)),
            (None, None) => continue,
        };
        let pagina = if uso > 0xffff { (uso >> 16) as u16 } else { global.pagina };
        if pagina == PAGINA_LED && d.luces.len() < MAX_LUCES as usize {
            d.luces.push((global.id, inicio.saturating_add(i), uso as u16));
        }
    }
}

fn agregar_campo(d: &mut Descriptor, global: &Global, local: &Local, inicio: u32, banderas: u32) {
    let pagina_de = |uso: u32| if uso > 0xffff { (uso >> 16) as u16 } else { global.pagina };
    let relativo = banderas & 4 != 0;
    if banderas & 2 != 0 {
        // Variable: un campo por elemento.
        for i in 0..global.cantidad {
            let uso = if !local.usos.is_empty() {
                local.usos[(i as usize).min(local.usos.len() - 1)]
            } else if let Some(minimo) = local.uso_min {
                let maximo = local.uso_max.unwrap_or(minimo);
                (minimo + i).min(maximo.max(minimo))
            } else {
                0
            };
            d.variables.push(Variable {
                id: global.id,
                bit: inicio + i * global.tamano,
                bits: global.tamano as u8,
                pagina: pagina_de(uso),
                uso: uso as u16,
                minimo: global.minimo,
                maximo: global.maximo,
                relativo,
            });
        }
    } else {
        // Arreglo: cada elemento elige un uso del rango.
        let primero = local.uso_min.or_else(|| local.usos.first().copied()).unwrap_or(0);
        d.matrices.push(Matriz {
            id: global.id,
            bit: inicio,
            bits: global.tamano as u8,
            cantidad: global.cantidad.min(u32::from(u16::MAX)) as u16,
            pagina: pagina_de(primero),
            uso_min: primero as u16,
            minimo: global.minimo,
            maximo: global.maximo,
        });
    }
}

impl Descriptor {
    pub fn tiene_teclado(&self) -> bool {
        self.variables.iter().any(|v| v.pagina == PAGINA_TECLADO)
            || self.matrices.iter().any(|m| m.pagina == PAGINA_TECLADO)
    }

    pub fn tiene_raton(&self) -> bool {
        self.variables.iter().any(|v| v.pagina == PAGINA_ESCRITORIO && (v.uso == 0x30 || v.uso == 0x31) && v.relativo)
    }

    pub fn tiene_consumidor(&self) -> bool {
        self.variables.iter().any(|v| v.pagina == PAGINA_CONSUMIDOR && !v.relativo)
            || self.matrices.iter().any(|m| m.pagina == PAGINA_CONSUMIDOR)
    }

    /// Descripción corta de lo que atiende (para el registro).
    pub fn resumen(&self) -> alloc::string::String {
        use alloc::format;
        format!(
            "{} variables, {} arreglos, {}reportes de hasta {} bytes{}{}{}",
            self.variables.len(),
            self.matrices.len(),
            if self.con_ids { "con identificador, " } else { "" },
            self.largo_maximo,
            if self.tiene_teclado() { ", teclado" } else { "" },
            if self.tiene_raton() { ", ratón" } else { "" },
            if self.tiene_consumidor() { ", control del consumidor" } else { "" },
        )
    }

    /// Las luces que puede encender `informe_de_luces` (bit 0 = uso 1).
    pub fn luces_que_tiene(&self) -> u8 {
        let Some(&(id, ..)) = self.luces.first() else { return 0 };
        self.luces.iter().filter(|l| l.0 == id && (1..=5).contains(&l.2)).fold(0, |m, l| m | 1 << (l.2 - 1))
    }

    /// El informe de salida que enciende las luces de `luces` (bit 0 = uso 1):
    /// su número y sus bytes enteros, con el número delante si los hay.
    pub fn informe_de_luces(&self, luces: u8) -> Option<(u8, Vec<u8>)> {
        let id = self.luces.first()?.0;
        let bits = self.salidas.iter().find(|s| s.0 == id)?.1;
        let desde = usize::from(self.con_ids);
        let largo = (bits as usize).div_ceil(8).min(64) + desde;
        let mut informe = alloc::vec![0u8; largo];
        if self.con_ids {
            *informe.first_mut()? = id;
        }
        for &(_, bit, uso) in self.luces.iter().filter(|l| l.0 == id && (1..=5).contains(&l.2)) {
            if luces & (1 << (uso - 1)) != 0
                && let Some(b) = informe.get_mut(desde + (bit / 8) as usize)
            {
                *b |= 1 << (bit % 8);
            }
        }
        Some((id, informe))
    }

    /// Decodifica un reporte de entrada. `None` si no sirve (largo cero,
    /// identificador que no se conoce o desborde de teclas).
    pub fn decodificar(&self, reporte: &[u8]) -> Option<Lectura> {
        if reporte.is_empty() {
            return None;
        }
        let (id, datos) = if self.con_ids { (reporte[0], &reporte[1..]) } else { (0, reporte) };
        let mut l = Lectura { id, ..Lectura::default() };
        let mut conocido = false;
        for v in self.variables.iter().filter(|v| v.id == id) {
            conocido = true;
            match (v.pagina, v.uso) {
                (PAGINA_TECLADO, uso) => {
                    l.tiene_teclas = true;
                    if leer_bits(datos, v.bit, v.bits) != 0 {
                        agregar_tecla(&mut l, PAGINA_TECLADO, uso);
                        if (0xe0..=0xe7).contains(&uso) {
                            l.modificadores |= 1 << (uso - 0xe0);
                        }
                    }
                }
                (PAGINA_BOTONES, uso @ 1..=32) => {
                    l.tiene_raton = true;
                    if leer_bits(datos, v.bit, v.bits) != 0 {
                        l.botones |= 1 << (uso - 1);
                    }
                }
                (PAGINA_ESCRITORIO, 0x30 | 0x31 | 0x38) if v.relativo => {
                    l.tiene_raton = true;
                    let n = leer_con_signo(datos, v.bit, v.bits);
                    match v.uso {
                        0x30 => l.x += n,
                        0x31 => l.y += n,
                        _ => l.rueda += n,
                    }
                }
                (PAGINA_CONSUMIDOR, 0x238) if v.relativo => {
                    l.tiene_raton = true;
                    l.rueda_h += leer_con_signo(datos, v.bit, v.bits);
                }
                (PAGINA_CONSUMIDOR, uso) if !v.relativo && v.bits <= 8 => {
                    l.tiene_teclas = true;
                    if leer_bits(datos, v.bit, v.bits) != 0 {
                        agregar_tecla(&mut l, PAGINA_CONSUMIDOR, uso);
                    }
                }
                (PAGINA_ESCRITORIO, uso @ 0x80..=0x8f) if v.bits == 1 => {
                    l.tiene_teclas = true;
                    if leer_bits(datos, v.bit, v.bits) != 0 {
                        agregar_tecla(&mut l, PAGINA_ESCRITORIO, uso);
                    }
                }
                _ => {}
            }
        }
        for m in self.matrices.iter().filter(|m| m.id == id) {
            conocido = true;
            if m.pagina != PAGINA_TECLADO && m.pagina != PAGINA_CONSUMIDOR && m.pagina != PAGINA_ESCRITORIO {
                continue;
            }
            l.tiene_teclas = true;
            for i in 0..u32::from(m.cantidad) {
                let valor = leer_bits(datos, m.bit + i * u32::from(m.bits), m.bits) as i64;
                if valor == 0 && m.minimo <= 0 {
                    continue;
                }
                if valor < i64::from(m.minimo) || valor > i64::from(m.maximo) {
                    continue;
                }
                if m.pagina == PAGINA_TECLADO && valor == 1 {
                    // Desborde del teclado: se ignora el reporte entero.
                    return None;
                }
                let uso = i64::from(m.uso_min) + valor - i64::from(m.minimo);
                if uso <= 0 || uso > 0xffff {
                    continue;
                }
                agregar_tecla(&mut l, m.pagina, uso as u16);
            }
        }
        if !conocido {
            return None;
        }
        l.teclas.sort_unstable();
        Some(l)
    }
}

fn agregar_tecla(l: &mut Lectura, pagina: u16, uso: u16) {
    if !l.teclas.contains(&(pagina, uso)) {
        l.teclas.push((pagina, uso));
    }
}
