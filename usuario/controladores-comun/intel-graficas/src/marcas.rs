//! El búfer de datos de la pantalla (DBuf) y las marcas de agua: cuánto de él
//! es de cada plano y cuándo pide memoria. Solo se programa el nivel 0 (la
//! memoria no entra en sus estados de ahorro mientras la pantalla lee), así que
//! las marcas nunca quedan cortas.

use alloc::format;

use controlador::fallo::Fallo;

use crate::chip::{Chip, Familia};
use crate::mmio::Mmio;
use crate::tiempos::tub;

const PLANO_WM: u32 = 0x70240;
const PLANO_WM_TRANS: u32 = 0x70268;
const PLANO_WM_SAGV: u32 = 0x70258;
const PLANO_BUF: u32 = 0x7027c;
const CUR_WM: u32 = 0x70140;
const CUR_WM_TRANS: u32 = 0x70168;
const CUR_WM_SAGV: u32 = 0x70158;
const CUR_BUF: u32 = 0x7017c;
const WM_ENCENDIDA: u32 = 1 << 31;

const DBUF_CTL: [u32; 4] = [0x45008, 0x44fe8, 0x44300, 0x44304];
const DBUF_PEDIDO: u32 = 1 << 31;
const DBUF_ESTADO: u32 = 1 << 30;

const PCODE_LATENCIA: u32 = 0x6;
const PCODE_SAGV: u32 = 0x21;
/// Registros de latencia desde Meteor Lake.
const LATENCIA_MTL: u32 = 0x45780;

/// La latencia de memoria del nivel 0, en microsegundos.
pub fn latencia(m: &Mmio, chip: &Chip) -> Result<u32, Fallo> {
    let us = if chip.pantalla >= 14 {
        m.leer(LATENCIA_MTL) & 0x1fff
    } else {
        m.pcode_leer(PCODE_LATENCIA, 0)? & 0xff
    };
    // Cero es un firmware que no la informa: se toma 2. Un margen de 1 más.
    let us = if us == 0 { 2 } else { us.min(255) };
    let ipc = matches!(chip.familia, Familia::KabyLake | Familia::CoffeeLake | Familia::CometLake);
    Ok(us + 1 + if ipc { 4 } else { 0 })
}

/// La memoria no cambia de frecuencia sola mientras se lee: con solo el nivel
/// 0 programado, el salto (SAGV) podría dejar la pantalla sin datos.
pub fn quitar_sagv(m: &Mmio, chip: &Chip) -> Result<(), Fallo> {
    if chip.pantalla >= 14 || chip.es_atom9() {
        return Ok(());
    }
    m.pcode_escribir(PCODE_SAGV, 0)
}

#[derive(Clone, Copy, Debug)]
pub struct Marca {
    pub bloques: u32,
    pub lineas: u32,
}

/// La marca de nivel 0 de una superficie lineal de `ancho` píxeles y `cpp`
/// bytes por píxel a `reloj_khz`.
pub fn calcular(chip: &Chip, latencia_us: u32, ancho: u32, cpp: u32, h_total: u32, reloj_khz: u32) -> Result<Marca, Fallo> {
    let (ancho, cpp, htotal, reloj, latencia) = (u64::from(ancho), u64::from(cpp), u64::from(h_total), u64::from(reloj_khz), u64::from(latencia_us));
    if htotal == 0 || reloj == 0 || ancho == 0 {
        return Err(Fallo::protocolo("marcas de agua de un modo vacío"));
    }
    // Todo en milésimas de bloque.
    let bloques_linea = ((ancho * cpp).div_ceil(512) + 1) * 1000;
    let mut metodo1 = latencia * reloj * cpp / 512;
    if chip.pantalla >= 10 {
        metodo1 += 1000;
    }
    let metodo2 = (latencia * reloj).div_ceil(htotal * 1000) * bloques_linea;
    let tiempo_linea = (htotal * 1000).div_ceil(reloj);
    let elegido = if cpp * htotal < 512 && ancho * cpp < 512 {
        metodo2
    } else if latencia >= tiempo_linea {
        if chip.pantalla == 9 { metodo1.min(metodo2) } else { metodo2 }
    } else {
        metodo1
    };
    let mut bloques = elegido.div_ceil(1000) + 1;
    if chip.pantalla >= 10 {
        bloques = bloques.max(bloques_linea.div_ceil(1000));
    }
    let lineas = elegido.div_ceil(bloques_linea);
    let maximo = if chip.pantalla >= 13 { 255 } else { 31 };
    if lineas > maximo {
        return Err(Fallo::no_soportado(&format!("un modo que pide {lineas} líneas de reserva (la pantalla admite {maximo})")));
    }
    Ok(Marca { bloques: bloques as u32, lineas: lineas as u32 })
}

/// Un trozo del DBuf: de `desde` hasta antes de `hasta`, en bloques.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Trozo {
    pub desde: u32,
    pub hasta: u32,
}

impl Trozo {
    pub fn largo(self) -> u32 {
        self.hasta.saturating_sub(self.desde)
    }

    fn registro(self) -> u32 {
        if self.hasta <= self.desde { 0 } else { self.desde | (self.hasta - 1) << 16 }
    }

    fn de(v: u32) -> Trozo {
        let (desde, hasta) = (v & 0x1fff, (v >> 16) & 0x1fff);
        Trozo { desde, hasta: if hasta == 0 { 0 } else { hasta + 1 } }
    }

    fn unir(self, otro: Trozo) -> Trozo {
        if self.largo() == 0 {
            otro
        } else if otro.largo() == 0 {
            self
        } else {
            Trozo { desde: self.desde.min(otro.desde), hasta: self.hasta.max(otro.hasta) }
        }
    }
}

/// La parte del DBuf que una tubería encendida ya tiene (planos 0 y 1 y puntero).
pub fn parte_de(m: &Mmio, tuberia: u8) -> Trozo {
    let t = tub(tuberia);
    [PLANO_BUF + t, PLANO_BUF + t + 0x100, CUR_BUF + t].iter().fold(Trozo::default(), |u, &r| u.unir(Trozo::de(m.leer(r))))
}

/// Enciende la porción `n` del DBuf.
pub fn encender_porcion(m: &Mmio, n: usize) -> Result<(), Fallo> {
    let Some(&r) = DBUF_CTL.get(n) else { return Ok(()) };
    if m.leer(r) & DBUF_ESTADO != 0 {
        return Ok(());
    }
    m.cambiar(r, 0, DBUF_PEDIDO);
    m.asentar(r);
    m.esperar("el búfer de la pantalla no encendió", r, DBUF_ESTADO, DBUF_ESTADO, 1_000).map(|_| ())
}

/// Qué pide cada plano de una tubería; `None` es apagado.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pedido {
    pub primario: Option<Marca>,
    pub superpuesto: Option<Marca>,
    pub cursor: Option<Marca>,
}

/// Cómo queda `parte` entre el primario, el superpuesto y el puntero.
pub fn repartir(parte: Trozo, pedido: &Pedido) -> Result<[Trozo; 3], Fallo> {
    let minimo = |w: Option<Marca>| w.map_or(0, |w| w.bloques + w.bloques.div_ceil(10) + 1);
    let cursor = minimo(pedido.cursor).max(32);
    let (a, b) = (minimo(pedido.primario), minimo(pedido.superpuesto));
    let libre = parte.largo().saturating_sub(cursor);
    if a + b > libre {
        return Err(Fallo::no_soportado(&format!(
            "estos planos a la vez: piden {} bloques del búfer de pantalla y la tubería tiene {}",
            a + b + cursor,
            parte.largo()
        )));
    }
    let sobra = libre - a - b;
    let del_b = if pedido.superpuesto.is_some() { b + sobra / 2 } else { 0 };
    let primero = Trozo { desde: parte.desde, hasta: parte.desde + (libre - del_b) };
    let segundo = Trozo { desde: primero.hasta, hasta: primero.hasta + del_b };
    let puntero = Trozo { desde: parte.hasta.saturating_sub(cursor), hasta: parte.hasta };
    Ok([primero, segundo, puntero])
}

/// Escribe los repartos y marcas de los planos encendidos. Entran con la
/// dirección de cada plano, que se escribe después.
pub fn programar(m: &Mmio, tuberia: u8, parte: Trozo, pedido: &Pedido) -> Result<(), Fallo> {
    let [primero, segundo, puntero] = repartir(parte, pedido)?;
    let t = tub(tuberia);
    for (plano, trozo, marca) in [(0u32, primero, pedido.primario), (1, segundo, pedido.superpuesto)] {
        let b = t + plano * 0x100;
        for nivel in 0..8 {
            let v = if nivel == 0 { registro(marca) } else { 0 };
            m.escribir(PLANO_WM + b + nivel * 4, v);
        }
        m.escribir(PLANO_WM_TRANS + b, 0);
        m.escribir(PLANO_WM_SAGV + b, 0);
        m.escribir(PLANO_BUF + b, if marca.is_some() { trozo.registro() } else { 0 });
    }
    for nivel in 0..8 {
        let v = if nivel == 0 { registro(pedido.cursor) } else { 0 };
        m.escribir(CUR_WM + t + nivel * 4, v);
    }
    m.escribir(CUR_WM_TRANS + t, 0);
    m.escribir(CUR_WM_SAGV + t, 0);
    m.escribir(CUR_BUF + t, puntero.registro());
    Ok(())
}

fn registro(m: Option<Marca>) -> u32 {
    m.map_or(0, |w| WM_ENCENDIDA | (w.lineas & 0x1fff) << 14 | (w.bloques & 0x1fff))
}
