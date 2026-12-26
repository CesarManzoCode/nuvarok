//! Los TD isócronos (4.3.2): hasta ocho paquetes en tramas seguidas, cada TD con
//! el número de su primera trama.

use alloc::vec::Vec;

use controlador::familias::usb::{Fin, PaqueteIsocrono};
use controlador::pci::dma::{publicar, recoger};
use controlador::{Causa, Fallo};
use usb_anfitrion::memoria::{Desc, PAGINA};
use usb_anfitrion::periodico::{distancia, intervalo_uf};
use usb_anfitrion::{Envio, Resultado};

use crate::colas::Punto;
use crate::control::Ohci;
use crate::regs::{codigo, ed, td};

/// Hasta dónde delante de la trama de ahora se programa.
const HORIZONTE: u32 = 2000;

struct TdIso {
    d: Desc,
    /// El primer paquete y cuántos.
    primero: usize,
    cuantos: usize,
}

pub struct TrabajoIso {
    tds: Vec<TdIso>,
    /// (desplazamiento, largo pedido).
    paquetes: Vec<(u32, u32)>,
    /// La trama del primer paquete.
    inicio: u32,
    entra: bool,
}

impl Ohci {
    pub fn enviar_iso(&mut self, p: &mut Punto, e: &Envio<'_>) -> Result<TrabajoIso, Fallo> {
        if e.largo == 0 {
            return Err(Fallo::no_soportado("una transferencia isócrona sin ningún byte"));
        }
        let paso = (intervalo_uf(&p.datos) / 8).max(1);
        let (periodo, fase) = p.reserva.map_or((1, 0), |r| (r.periodo, r.fase));
        let ahora = self.numero_trama();
        let minimo = (ahora + 2) & 0xffff;
        let alinear = |t: u32| (t + (fase + periodo - t % periodo) % periodo) & 0xffff;
        let (inicio, perdida) = match e.trama {
            Some(t) => {
                let s = (t / 8) & 0xffff;
                (s, distancia(minimo, s, 1 << 16) < 0)
            }
            None => {
                let s = p.proximo.filter(|&s| distancia(minimo, s, 1 << 16) >= 0);
                (s.unwrap_or_else(|| alinear(minimo)), false)
            }
        };
        let total = e.paquetes.len();
        let dura = (total as u32).saturating_mul(paso);
        let lejos = distancia(ahora, inicio, 1 << 16).max(0) as u32;
        if !perdida && lejos.saturating_add(dura) > HORIZONTE {
            return Err(Fallo::nuevo(Causa::Lleno, "ya hay demasiado isócrono programado por delante"));
        }
        let mut desde = 0u32;
        let paquetes: Vec<(u32, u32)> = e
            .paquetes
            .iter()
            .map(|&n| {
                let p = (desde, n);
                desde = desde.wrapping_add(n);
                p
            })
            .collect();
        let mut t = TrabajoIso { tds: Vec::new(), paquetes, inicio, entra: e.entra };
        if perdida {
            return Ok(t);
        }
        // Qué paquetes van en cada TD: seguidos solo si salen en tramas
        // seguidas y entran en dos páginas.
        let mut grupos = Vec::new();
        let mut k = 0usize;
        while k < total {
            let en = e.datos.bus(t.paquetes[k].0 as usize) as usize % PAGINA;
            let (mut n, mut bytes) = (1usize, t.paquetes[k].1 as usize);
            while paso == 1 && n < 8 && k + n < total && en + bytes + (t.paquetes[k + n].1 as usize) < 2 * PAGINA {
                bytes += t.paquetes[k + n].1 as usize;
                n += 1;
            }
            grupos.push((k, n, bytes));
            k += n;
        }
        if self.itds.disponibles() < grupos.len() {
            return Err(Fallo::nuevo(Causa::Lleno, "no quedan descriptores TD isócronos"));
        }
        let mut nuevos = Vec::new();
        for _ in 0..grupos.len() {
            match self.itds.tomar() {
                Ok(d) => nuevos.push(d),
                Err(f) => {
                    nuevos.into_iter().for_each(|d| self.itds.soltar(d));
                    return Err(f);
                }
            }
        }
        let mut d = p.ficticio;
        let ultimo = grupos.len() - 1;
        for (i, (&(k, n, bytes), &siguiente)) in grupos.iter().zip(&nuevos).enumerate() {
            let trama = (inicio + k as u32 * paso) & 0xffff;
            // Una transferencia vacía al final del búfer no tiene dirección
            // propia: se usa la del último byte.
            let empieza = e.datos.bus((t.paquetes[k].0 as usize).min(e.largo - 1));
            let pagina = empieza & !0xfff;
            let interrumpe = if i == ultimo { 0 } else { td::SIN_INTERRUPCION };
            self.itds.poner(d, 0, trama | (n as u32 - 1) << 24 | interrumpe << td::INTERRUPCION_DESDE | td::SIN_TOCAR);
            self.itds.poner(d, 1, pagina);
            self.itds.poner(d, 2, self.itds.bus(siguiente));
            self.itds.poner(d, 3, empieza.wrapping_add(bytes as u32).wrapping_sub(1));
            // Los ocho PSW: desplazamiento (13 bits, el 12 es la segunda
            // página) y código «sin tocar».
            let mut psw = [0u16; 8];
            let base = t.paquetes[k].0;
            for (j, w) in psw.iter_mut().enumerate().take(n) {
                let dentro = (empieza & 0xfff) + (t.paquetes[k + j].0 - base);
                *w = 0xe000 | (dentro & 0x1fff) as u16;
            }
            for j in 0..4 {
                self.itds.poner(d, 4 + j, u32::from(psw[2 * j]) | u32::from(psw[2 * j + 1]) << 16);
            }
            t.tds.push(TdIso { d, primero: k, cuantos: n });
            d = siguiente;
        }
        publicar();
        self.eds.poner(p.ed, ed::FINAL, self.itds.bus(d));
        p.ficticio = d;
        publicar();
        p.proximo = Some((inicio + dura) & 0xffff);
        Ok(t)
    }

    pub fn examinar_iso(&mut self, p: &Punto, t: &TrabajoIso) -> Option<Resultado> {
        let primero = self.eds.leer(p.ed, ed::PRIMERO);
        recoger();
        let retirados = t.tds.iter().position(|x| self.itds.bus(x.d) == primero & !0xf).unwrap_or(t.tds.len());
        if retirados < t.tds.len() {
            return None;
        }
        let mut salida: Vec<PaqueteIsocrono> = t
            .paquetes
            .iter()
            .map(|&(desplazamiento, _)| PaqueteIsocrono { desplazamiento, largo: 0, bien: false })
            .collect();
        let (mut peor, mut fallo) = (0, None);
        for x in &t.tds {
            for j in 0..x.cuantos {
                let w = self.itds.leer(x.d, 4 + j / 2) >> (16 * (j % 2));
                let c = (w >> 12) & 0xf;
                let k = x.primero + j;
                let pedido = t.paquetes[k].1;
                // Con `DataUnderrun` llegó, pero corto.
                if c == codigo::BIEN || (t.entra && c == codigo::FALTARON) {
                    salida[k].largo = if t.entra { (w & 0x7ff).min(pedido) } else { pedido };
                    salida[k].bien = true;
                } else if c < codigo::SIN_TOCAR {
                    peor = c;
                    fallo.get_or_insert(match c {
                        codigo::DESBORDE => Fin::Desborde,
                        codigo::BUFER_LLENO | codigo::BUFER_VACIO => Fin::Bufer,
                        _ => Fin::Transaccion,
                    });
                }
            }
        }
        let fin = if salida.iter().any(|x| x.bien) { Fin::Bien } else { fallo.unwrap_or(Fin::Perdida) };
        let total = salida.iter().map(|x| x.largo as usize).sum();
        let mut r = Resultado::de(fin, peor, total);
        r.paquetes = salida;
        r.trama = t.inicio * 8;
        Some(r)
    }

    pub fn soltar_iso(&mut self, t: TrabajoIso) {
        for x in t.tds {
            self.itds.soltar(x.d);
        }
    }
}
