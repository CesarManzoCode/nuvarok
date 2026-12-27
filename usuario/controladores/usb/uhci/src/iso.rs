//! Lo isócrono: un TD por paquete, puesto en la entrada de su trama.

use alloc::vec::Vec;

use biblioteca::tiempo::monotonico;
use controlador::familias::usb::{Fin, PaqueteIsocrono, Velocidad};
use controlador::pci::dma::{publicar, recoger};
use controlador::{Causa, Fallo};
use usb_anfitrion::memoria::Desc;
use usb_anfitrion::periodico::{distancia, intervalo_uf};
use usb_anfitrion::{DatosPunto, Envio, Resultado};

use crate::agenda::{Reservado, TRAMAS, VUELTA_TRAMAS};
use crate::control::Uhci;
use crate::regs::td;

/// Hasta dónde delante de la trama de ahora se programa: menos que la lista.
const HORIZONTE: u32 = 900;

pub struct PuntoIso {
    pub datos: DatosPunto,
    reserva: Reservado,
    /// La trama que sigue a lo último programado.
    proximo: Option<u32>,
    /// Lo programado: (entrada de la lista, TD).
    enlazados: Vec<(usize, Desc)>,
    parado: bool,
}

pub struct TrabajoIso {
    /// (TD, paquete).
    tds: Vec<(Desc, usize)>,
    /// (desplazamiento, largo pedido).
    paquetes: Vec<(u32, u32)>,
    /// La trama del primer paquete.
    inicio: u32,
    /// Cuándo ya tuvo que pasar todo, en ns monótonos.
    vence: i64,
}

impl Uhci {
    pub fn abrir_iso(&mut self, d: &DatosPunto) -> Result<PuntoIso, Fallo> {
        if d.velocidad != Velocidad::Completa {
            return Err(Fallo::no_soportado("un punto isócrono que no es de plena velocidad"));
        }
        let reserva = self.reservar(d)?;
        Ok(PuntoIso { datos: *d, reserva, proximo: None, enlazados: Vec::new(), parado: false })
    }

    pub fn cerrar_iso(&mut self, mut p: PuntoIso) {
        self.parar_iso(&mut p);
        self.liberar(p.reserva);
    }

    pub fn parar_iso(&mut self, p: &mut PuntoIso) {
        if p.parado {
            return;
        }
        for &(trama, d) in &p.enlazados {
            self.sacar(trama, d);
        }
        p.parado = true;
        if !p.enlazados.is_empty() {
            self.esperar_tramas(1);
        }
        recoger();
    }

    /// Vuelve a enlazar lo que todavía está por delante.
    pub fn seguir_iso(&mut self, p: &mut PuntoIso) {
        if !p.parado {
            return;
        }
        p.parado = false;
        let ahora = self.numero_trama() as usize % TRAMAS;
        for &(trama, d) in &p.enlazados {
            if (2..HORIZONTE as usize).contains(&((trama + TRAMAS - ahora) % TRAMAS)) {
                self.iso_en[trama].push(d);
                self.tejer_trama(trama);
            }
        }
    }

    fn sacar(&mut self, trama: usize, d: Desc) {
        if let Some(i) = self.iso_en[trama].iter().position(|&x| x == d) {
            self.iso_en[trama].remove(i);
            self.tejer_trama(trama);
        }
    }

    pub fn enviar_iso(&mut self, p: &mut PuntoIso, e: &Envio<'_>) -> Result<TrabajoIso, Fallo> {
        let paso = (intervalo_uf(&p.datos) / 8).max(1);
        let (periodo, fase) = (p.reserva.periodo.max(1), p.reserva.fase);
        let ahora = self.numero_trama();
        let minimo = (ahora + 2) % VUELTA_TRAMAS;
        let alinear = |t: u32| (t + (fase + periodo - t % periodo) % periodo) % VUELTA_TRAMAS;
        let (inicio, perdida) = match e.trama {
            Some(t) => {
                let s = (t / 8) % VUELTA_TRAMAS;
                (s, distancia(minimo, s, VUELTA_TRAMAS) < 0)
            }
            None => {
                let s = p.proximo.filter(|&s| distancia(minimo, s, VUELTA_TRAMAS) >= 0);
                (s.unwrap_or_else(|| alinear(minimo)), false)
            }
        };
        let dura = (e.paquetes.len() as u32).saturating_mul(paso);
        let lejos = distancia(ahora, inicio, VUELTA_TRAMAS).max(0) as u32;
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
        let vence = monotonico().saturating_add(i64::from(lejos.saturating_add(dura) + 10) * 1_000_000);
        let mut t = TrabajoIso { tds: Vec::new(), paquetes, inicio, vence };
        if perdida {
            return Ok(t);
        }
        if self.tds.disponibles() < t.paquetes.len() {
            return Err(Fallo::nuevo(Causa::Lleno, "no quedan descriptores TD"));
        }
        let pid = if e.entra { td::PID_ENTRA } else { td::PID_SALE };
        let direccion = u32::from(p.datos.aparato) << 8 | p.datos.numero() << 15;
        for (k, &(en, largo)) in t.paquetes.iter().enumerate() {
            let d = match self.tds.tomar() {
                Ok(d) => d,
                Err(f) => {
                    self.soltar_iso(p, t);
                    return Err(f);
                }
            };
            let ioc = if k + 1 == e.paquetes.len() { td::IOC } else { 0 };
            self.tds.poner(d, td::PEDIDO, td::pedir(largo as usize) | direccion | pid);
            self.tds.poner(d, td::BUFER, if largo != 0 { e.datos.bus(en as usize) } else { 0 });
            self.tds.poner(d, td::ESTADO, td::ACTIVO | td::ISOCRONO | ioc);
            publicar();
            let trama = (inicio + k as u32 * paso) as usize % TRAMAS;
            p.enlazados.push((trama, d));
            if !p.parado {
                self.iso_en[trama].push(d);
                self.tejer_trama(trama);
            }
            t.tds.push((d, k));
        }
        p.proximo = Some((inicio + dura) % VUELTA_TRAMAS);
        Ok(t)
    }

    pub fn examinar_iso(&mut self, t: &TrabajoIso) -> Option<Resultado> {
        let ahora = self.numero_trama();
        // Un TD cuya trama pasó sin atenderlo sigue activo.
        let ultimo = t.inicio.wrapping_add(t.paquetes.len() as u32) % VUELTA_TRAMAS;
        let pasado = monotonico() > t.vence || distancia(ultimo, ahora, VUELTA_TRAMAS) > 1;
        if !pasado && t.tds.iter().any(|&(d, _)| self.tds.leer(d, td::ESTADO) & td::ACTIVO != 0) {
            return None;
        }
        recoger();
        let mut salida: Vec<PaqueteIsocrono> = t
            .paquetes
            .iter()
            .map(|&(desplazamiento, _)| PaqueteIsocrono { desplazamiento, largo: 0, bien: false })
            .collect();
        let (mut codigo, mut fallo) = (0, None);
        for &(d, k) in &t.tds {
            let st = self.tds.leer(d, td::ESTADO);
            if st & td::ACTIVO != 0 {
                continue;
            }
            if st & td::CUALQUIER_ERROR != 0 {
                codigo = st >> 16 & 0xff;
                fallo.get_or_insert(if st & td::DESBORDE != 0 {
                    Fin::Desborde
                } else if st & td::ERROR_BUFER != 0 {
                    Fin::Bufer
                } else {
                    Fin::Transaccion
                });
                continue;
            }
            salida[k].largo = td::movidos(st).min(t.paquetes[k].1);
            salida[k].bien = true;
        }
        let fin = if salida.iter().any(|x| x.bien) { Fin::Bien } else { fallo.unwrap_or(Fin::Perdida) };
        let total = salida.iter().map(|x| x.largo as usize).sum();
        let mut r = Resultado::de(fin, codigo, total);
        r.paquetes = salida;
        r.trama = t.inicio * 8;
        Some(r)
    }

    pub fn soltar_iso(&mut self, p: &mut PuntoIso, t: TrabajoIso) {
        for (d, _) in t.tds {
            if let Some(i) = p.enlazados.iter().position(|&(_, x)| x == d) {
                let (trama, d) = p.enlazados.remove(i);
                self.sacar(trama, d);
                self.tds.soltar(d);
            }
        }
    }
}
