//! El protocolo RMI4: la tabla de funciones (PDT) y lo que se usa de cada una:
//! F01 (el chip), F11 o F12 (los dedos), F30 o F3A (los botones) y F03 (la
//! palanca que cuelga del panel).

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use controlador::Fallo;

use crate::transporte::Bus;

const PRIMERA_FUNCION: u16 = 0x00e9;
const ULTIMA_FUNCION: u16 = 0x0005;

#[derive(Clone, Copy, Default)]
pub struct Funcion {
    pub consulta: u16,
    pub orden: u16,
    pub control: u16,
    pub datos: u16,
    /// Primer bit de interrupción y cuántos tiene.
    irq: u16,
    irqs: u16,
}

#[derive(Default)]
pub struct Tabla {
    pub f01: Option<Funcion>,
    pub f03: Option<Funcion>,
    pub f11: Option<Funcion>,
    pub f12: Option<Funcion>,
    pub f30: Option<Funcion>,
    pub f3a: Option<Funcion>,
    total_irq: u16,
}

impl Tabla {
    pub fn recorrer(bus: &mut Bus) -> Result<Tabla, Fallo> {
        let mut t = Tabla::default();
        let mut vacias = 0;
        for pagina in 0..=0xffu16 {
            let base = pagina << 8;
            let mut halladas = 0;
            let mut donde = PRIMERA_FUNCION;
            while donde >= ULTIMA_FUNCION {
                let mut e = [0u8; 6];
                bus.leer(base + donde, &mut e)?;
                if e[5] == 0 || e[5] == 0xff {
                    break;
                }
                let en = |b: u8| base + u16::from(b);
                let irqs = u16::from(e[4] & 0x07);
                let f = Funcion { consulta: en(e[0]), orden: en(e[1]), control: en(e[2]), datos: en(e[3]), irq: t.total_irq, irqs };
                t.total_irq = t.total_irq.saturating_add(irqs);
                match e[5] {
                    0x01 => t.f01 = Some(f),
                    0x03 => t.f03 = Some(f),
                    0x11 => t.f11 = Some(f),
                    0x12 => t.f12 = Some(f),
                    0x30 => t.f30 = Some(f),
                    0x3a => t.f3a = Some(f),
                    _ => {}
                }
                halladas += 1;
                donde = donde.saturating_sub(6);
            }
            vacias = if halladas == 0 { vacias + 1 } else { 0 };
            if vacias >= 2 {
                break;
            }
        }
        if t.f01.is_none() || (t.f11.is_none() && t.f12.is_none()) {
            return Err(Fallo::protocolo(String::from("el chip RMI no declara F01 y F11 o F12 (¿está en su cargador?)")));
        }
        Ok(t)
    }

    /// La máscara de interrupciones de las funciones que se atienden.
    pub fn mascara(&self) -> Vec<u8> {
        let mut m = vec![0u8; usize::from(self.total_irq).div_ceil(8)];
        for f in [self.f01, self.f03, self.f11, self.f12, self.f30, self.f3a].into_iter().flatten() {
            for b in f.irq..f.irq.saturating_add(f.irqs) {
                if let Some(byte) = m.get_mut(usize::from(b / 8)) {
                    *byte |= 1 << (b % 8);
                }
            }
        }
        m
    }
}

#[derive(Clone, Copy, Default)]
pub struct Superficie {
    pub x_max: i32,
    pub y_max: i32,
    pub x_mm: i32,
    pub y_mm: i32,
    pub dedos: usize,
    /// F11: se declara clickpad.
    pub clickpad: bool,
    /// Se toca lo que se ve.
    pub pantalla: bool,
}

/// F11: la superficie y cuántos bytes hay que leer.
pub fn f11(bus: &mut Bus, f: Funcion) -> Result<(Superficie, usize), Fallo> {
    let uno = |bus: &mut Bus, donde: u16| -> Result<u8, Fallo> {
        let mut r = [0u8; 1];
        bus.leer(donde, &mut r)?;
        Ok(r[0])
    };
    let general = uno(bus, f.consulta)?;
    let sensor = f.consulta.wrapping_add(1);
    let mut q = [0u8; 4];
    bus.leer(sensor, &mut q)?;
    if q[0] & 0x10 == 0 {
        return Err(Fallo::no_soportado("un F11 que no da posiciones absolutas"));
    }
    let dedos = if q[0] & 0x07 == 5 { 10 } else { usize::from(q[0] & 0x07) + 1 };
    let mut s = Superficie { dedos, ..Superficie::default() };

    // Las consultas opcionales van seguidas: se salta hasta la de la medida.
    let mut donde = sensor.wrapping_add(4);
    let absoluto = uno(bus, donde)?;
    donde = donde.wrapping_add(1);
    if q[0] & 0x08 != 0 {
        donde = donde.wrapping_add(1);
    }
    let mut formas = false;
    if q[0] & 0x20 != 0 {
        let mut g = [0u8; 2];
        bus.leer(donde, &mut g)?;
        formas = g[1] & 0x04 != 0;
        donde = donde.wrapping_add(2);
    }
    if general & 0x08 != 0 {
        donde = donde.wrapping_add(1);
    }
    if formas {
        donde = donde.wrapping_add(1);
    }
    if general & 0x10 != 0 {
        donde = donde.wrapping_add(1);
    }
    let mut extra = 0;
    if general & 0x20 != 0 {
        extra = uno(bus, donde)?;
        donde = donde.wrapping_add(1);
    }
    if absoluto & 0x80 != 0 {
        donde = donde.wrapping_add(1);
    }
    if extra & 0x10 != 0 {
        let v = uno(bus, donde)?;
        s.pantalla = v & 0x04 != 0;
        s.clickpad = v & 0x18 != 0;
        donde = donde.wrapping_add(1);
    }
    if extra & 0x20 != 0 {
        let mut m = [0u8; 4];
        bus.leer(donde, &mut m)?;
        s.x_mm = i32::from(u16::from_le_bytes([m[0], m[1]])) / 10;
        s.y_mm = i32::from(u16::from_le_bytes([m[2], m[3]])) / 10;
    }

    let mut maximo = [0u8; 4];
    bus.leer(f.control.wrapping_add(6), &mut maximo)?;
    s.x_max = i32::from(u16::from_le_bytes([maximo[0], maximo[1]]));
    s.y_max = i32::from(u16::from_le_bytes([maximo[2], maximo[3]]));
    Ok((s, dedos.div_ceil(4) + dedos * 5))
}

/// Un registro de paquete: su número, su largo y qué partes tiene.
struct Registro {
    numero: u16,
    largo: usize,
    partes: u64,
}

/// El descriptor de un grupo de registros de paquete, en tres direcciones
/// seguidas: largo de la presencia, presencia y estructura.
fn descriptor(bus: &mut Bus, donde: u16) -> Result<Vec<Registro>, Fallo> {
    let malo = || Fallo::protocolo(String::from("descriptor de registros de F12 incoherente"));
    let mut n = [0u8; 1];
    bus.leer(donde, &mut n)?;
    let n = usize::from(n[0]);
    if !(1..=35).contains(&n) {
        return Err(malo());
    }
    let mut p = vec![0u8; n];
    bus.leer(donde.wrapping_add(1), &mut p)?;
    let (desde, largo) = if p[0] == 0 {
        if n < 3 {
            return Err(malo());
        }
        (3, usize::from(u16::from_le_bytes([p[1], p[2]])))
    } else {
        (1, usize::from(p[0]))
    };
    let mut e = vec![0u8; largo];
    bus.leer(donde.wrapping_add(2), &mut e)?;
    let mut registros = Vec::new();
    let mut i = 0;
    for numero in 0..(n - desde) * 8 {
        if p[desde + numero / 8] & 1 << (numero % 8) == 0 {
            continue;
        }
        if i >= e.len() {
            break;
        }
        let mut tam = usize::from(e[i]);
        i += 1;
        if tam == 0 {
            let b = e.get(i..i + 2).ok_or_else(malo)?;
            tam = usize::from(u16::from_le_bytes([b[0], b[1]]));
            i += 2;
        }
        if tam == 0 {
            let b = e.get(i..i + 4).ok_or_else(malo)?;
            tam = u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize;
            i += 4;
        }
        // Siete partes por byte; el bit alto dice que sigue.
        let mut partes = 0u64;
        let mut parte = 0;
        loop {
            let b = *e.get(i).ok_or_else(malo)?;
            i += 1;
            if parte < 63 {
                partes |= u64::from(b & 0x7f) << parte;
            }
            parte += 7;
            if b & 0x80 == 0 {
                break;
            }
        }
        if tam > 0 && tam <= 4096 {
            registros.push(Registro { numero: numero as u16, largo: tam, partes });
        }
    }
    Ok(registros)
}

/// F12: la superficie, cuántos bytes hay que leer y dónde empiezan los objetos.
pub fn f12(bus: &mut Bus, f: Funcion) -> Result<(Superficie, usize, usize), Fallo> {
    let mut q = [0u8; 1];
    bus.leer(f.consulta, &mut q)?;
    if q[0] & 1 == 0 {
        return Err(Fallo::no_soportado("un F12 sin descriptor de registros"));
    }
    let consulta = descriptor(bus, f.consulta.wrapping_add(1))?;
    let control = descriptor(bus, f.consulta.wrapping_add(4))?;
    let datos = descriptor(bus, f.consulta.wrapping_add(7))?;

    let mut s = Superficie::default();
    let (mut total, mut objetos) = (0usize, None);
    for r in &datos {
        if r.numero == 1 {
            objetos = Some(total);
            s.dedos = r.partes.count_ones() as usize;
        }
        total = total.saturating_add(r.largo);
    }
    let Some(objetos) = objetos else {
        return Err(Fallo::protocolo(String::from("el F12 no declara los datos de los objetos")));
    };
    if total > 4096 || s.dedos == 0 {
        return Err(Fallo::protocolo(format!("F12 con {} bytes y {} objetos", total, s.dedos)));
    }

    // Cada registro presente ocupa una dirección, en el orden de su número.
    let lugar = |v: &[Registro], n: u16| v.iter().position(|r| r.numero == n).map(|i| (i as u16, i));
    let Some((d, i)) = lugar(&control, 8) else {
        return Err(Fallo::protocolo(String::from("el F12 no dice la medida de su superficie")));
    };
    let r = &control[i];
    let mut b = vec![0u8; r.largo.min(15)];
    bus.leer(f.control.wrapping_add(d), &mut b)?;
    let palabra = |i: usize| b.get(i..i + 2).map_or(0, |p| i32::from(u16::from_le_bytes([p[0], p[1]])));
    let mut en = 0;
    if r.partes & 1 != 0 {
        (s.x_max, s.y_max) = (palabra(0), palabra(2));
        en += 4;
    }
    let mut paso = (0, 0);
    if r.partes & 2 != 0 {
        paso = (palabra(en), palabra(en + 2));
        en += 4;
    }
    if r.partes & 4 != 0 {
        en += 4;
    }
    if let Some((d, _)) = lugar(&consulta, 9) {
        let mut ppm = [0u8; 1];
        bus.leer(f.consulta.wrapping_add(d), &mut ppm)?;
        if ppm[0] != 0 {
            (s.x_mm, s.y_mm) = (s.x_max / i32::from(ppm[0]), s.y_max / i32::from(ppm[0]));
        }
    } else if r.partes & 8 != 0 {
        let rx = i32::from(b.get(en).copied().unwrap_or(0));
        let tx = i32::from(b.get(en + 1).copied().unwrap_or(0));
        (s.x_mm, s.y_mm) = ((paso.0 * rx) >> 12, (paso.1 * tx) >> 12);
    }
    Ok((s, total, objetos))
}

/// Los botones de F30 o F3A: cuántos bytes de datos y cuáles líneas son botón.
pub struct Botones {
    pub datos: u16,
    pub bytes: usize,
    pub validos: Vec<usize>,
}

pub fn f30(bus: &mut Bus, f: Funcion) -> Result<Botones, Fallo> {
    let mut q = [0u8; 2];
    bus.leer(f.consulta, &mut q)?;
    let n = usize::from(q[1] & 0x1f);
    let bytes = n.div_ceil(8);
    let mut botones = Botones { datos: f.datos, bytes, validos: Vec::new() };
    // Sin GPIO no hay botones que leer.
    if q[0] & 0x08 == 0 || n == 0 {
        return Ok(botones);
    }
    // Control: [LED], modo, dirección, datos.
    let antes = if q[0] & 0x04 != 0 { bytes } else { 0 } + 1;
    let mut c = vec![0u8; bytes * 2];
    bus.leer(f.control.wrapping_add(antes as u16), &mut c)?;
    // Botón: línea de entrada con su dato en uno.
    botones.validos = (0..n.min(6)).filter(|&i| c[i / 8] & 1 << (i % 8) == 0 && c[bytes + i / 8] & 1 << (i % 8) != 0).collect();
    Ok(botones)
}

pub fn f3a(bus: &mut Bus, f: Funcion) -> Result<Botones, Fallo> {
    let mut n = [0u8; 1];
    bus.leer(f.consulta, &mut n)?;
    let n = usize::from(n[0] & 0x7f);
    let bytes = n.div_ceil(8);
    let mut botones = Botones { datos: f.datos, bytes, validos: Vec::new() };
    if n == 0 {
        return Ok(botones);
    }
    let mut hay = vec![0u8; bytes];
    bus.leer(f.consulta.wrapping_add(1), &mut hay)?;
    let mut salida = vec![0u8; bytes];
    bus.leer(f.control.wrapping_add(1), &mut salida)?;
    botones.validos = (0..n.min(6)).filter(|&i| hay[i / 8] & 1 << (i % 8) != 0 && salida[i / 8] & 1 << (i % 8) == 0).collect();
    Ok(botones)
}
