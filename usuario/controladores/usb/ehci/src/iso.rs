//! Lo isócrono: un iTD por trama en alta velocidad (hasta ocho transacciones)
//! y un siTD por paquete detrás de un traductor. Van delante de los QH en la
//! lista de tramas.

use alloc::vec::Vec;

use biblioteca::tiempo::monotonico;
use controlador::familias::usb::{Fin, PaqueteIsocrono, Velocidad};
use controlador::pci::dma::{publicar, recoger};
use controlador::{Causa, Fallo};
use usb_anfitrion::memoria::{Desc, PAGINA};
use usb_anfitrion::periodico::distancia;
use usb_anfitrion::{DatosPunto, Envio, Resultado};

use crate::agenda::{BYTES_PARTIDOS, Reservado, TRAMAS, traductor};
use crate::control::{Ehci, VUELTA_UF};
use crate::regs::{enlace, iso};

/// Hasta dónde delante de ahora se programa, en microtramas: menos que la
/// lista y que media vuelta del contador.
const HORIZONTE: u32 = 900 * 8;

pub struct PuntoIso {
    pub datos: DatosPunto,
    reserva: Reservado,
    /// La microtrama que sigue a lo último programado.
    proximo: Option<u32>,
    /// Lo programado: (entrada de la lista, descriptor, es siTD).
    enlazados: Vec<(usize, Desc, bool)>,
    parado: bool,
}

struct Td {
    d: Desc,
    partido: bool,
    /// La primera microtrama de su trama.
    uf: u32,
    /// (paquete, microtrama dentro de la trama).
    paquetes: Vec<(usize, u32)>,
}

pub struct TrabajoIso {
    tds: Vec<Td>,
    /// (desplazamiento, largo pedido).
    paquetes: Vec<(u32, u32)>,
    inicio: u32,
    entra: bool,
    /// Cuándo ya tuvo que pasar todo, en ns monótonos.
    vence: i64,
}

impl Ehci {
    pub fn abrir_iso(&mut self, d: &DatosPunto) -> Result<PuntoIso, Fallo> {
        let reserva = self.reservar(d)?;
        Ok(PuntoIso { datos: *d, reserva, proximo: None, enlazados: Vec::new(), parado: false })
    }

    pub fn cerrar_iso(&mut self, mut p: PuntoIso) {
        self.parar_iso(&mut p);
        self.liberar(&p.reserva);
    }

    fn meter(&mut self, trama: usize, d: Desc, partido: bool) {
        self.iso_en[trama].push((d, partido));
        self.tejer_trama(trama);
    }

    fn sacar(&mut self, trama: usize, d: Desc, partido: bool) {
        if let Some(i) = self.iso_en[trama].iter().position(|&x| x == (d, partido)) {
            self.iso_en[trama].remove(i);
            self.tejer_trama(trama);
        }
    }

    pub fn parar_iso(&mut self, p: &mut PuntoIso) {
        if p.parado {
            return;
        }
        for &(trama, d, partido) in &p.enlazados {
            self.sacar(trama, d, partido);
        }
        p.parado = true;
        if !p.enlazados.is_empty() {
            self.esperar_tramas(2);
        }
        recoger();
    }

    /// Vuelve a enlazar lo que todavía está por delante.
    pub fn seguir_iso(&mut self, p: &mut PuntoIso) {
        if !p.parado {
            return;
        }
        p.parado = false;
        let ahora = self.microtrama();
        for &(trama, d, partido) in &p.enlazados {
            let faltan = (trama + TRAMAS - (ahora as usize / 8) % TRAMAS) % TRAMAS;
            if (2..HORIZONTE as usize / 8).contains(&faltan) {
                self.meter(trama, d, partido);
            }
        }
    }

    pub fn enviar_iso(&mut self, p: &mut PuntoIso, e: &Envio<'_>) -> Result<TrabajoIso, Fallo> {
        let periodo = p.reserva.periodo_uf.max(1);
        let fase = p.reserva.fase_uf % periodo;
        let ahora = self.microtrama();
        let minimo = (ahora + 16 + self.umbral_iso) % VUELTA_UF;
        let alinear = |t: u32| (t + (fase + periodo - t % periodo) % periodo) % VUELTA_UF;
        let (inicio, perdida) = match e.trama {
            Some(t) => {
                let s = alinear(t % VUELTA_UF);
                (s, distancia(minimo, s, VUELTA_UF) < 0)
            }
            None => {
                let s = p.proximo.filter(|&s| distancia(minimo, s, VUELTA_UF) >= 0);
                (s.unwrap_or_else(|| alinear(minimo)), false)
            }
        };
        let cuantos = e.paquetes.len() as u32;
        let dura = cuantos.saturating_mul(periodo);
        let lejos = distancia(ahora, inicio, VUELTA_UF).max(0) as u32;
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
        let vence = monotonico().saturating_add(i64::from(lejos.saturating_add(dura) + 80) * 125_000);
        let mut t = TrabajoIso { tds: Vec::new(), paquetes, inicio, entra: e.entra, vence };
        if perdida {
            return Ok(t);
        }
        let partido = p.datos.velocidad != Velocidad::Alta;
        // Qué paquetes van en cada trama.
        let mut grupos: Vec<(u32, Vec<(usize, u32)>)> = Vec::new();
        for k in 0..cuantos {
            let uf = (inicio + k * periodo) % VUELTA_UF;
            let trama = uf & !7;
            match grupos.last_mut() {
                Some(g) if g.0 == trama && !partido => g.1.push((k as usize, uf % 8)),
                _ => grupos.push((trama, alloc::vec![(k as usize, uf % 8)])),
            }
        }
        let libres = if partido { self.sitds.disponibles() } else { self.itds.disponibles() };
        if libres < grupos.len() {
            return Err(Fallo::nuevo(Causa::Lleno, "no quedan descriptores isócronos"));
        }
        for (uf, en) in grupos {
            let d = if partido { self.sitds.tomar() } else { self.itds.tomar() };
            let d = match d {
                Ok(d) => d,
                Err(f) => {
                    self.soltar_iso(p, t);
                    return Err(f);
                }
            };
            let ultimo = en.iter().any(|&(k, _)| k + 1 == e.paquetes.len());
            if partido {
                self.escribir_sitd(p, e, d, t.paquetes[en[0].0], ultimo);
            } else {
                self.escribir_itd(p, e, d, &t.paquetes, &en, ultimo);
            }
            publicar();
            let trama = (uf / 8) as usize % TRAMAS;
            self.isos += 1;
            p.enlazados.push((trama, d, partido));
            if !p.parado {
                self.meter(trama, d, partido);
            }
            t.tds.push(Td { d, partido, uf, paquetes: en });
        }
        self.ajustar_horarios();
        p.proximo = Some((inicio + dura) % VUELTA_UF);
        Ok(t)
    }

    /// Un iTD (3.3): ocho transacciones sobre hasta siete páginas seguidas en
    /// el búfer, aunque no lo estén en el bus.
    fn escribir_itd(&self, p: &PuntoIso, e: &Envio<'_>, d: Desc, paquetes: &[(u32, u32)], en: &[(usize, u32)], ultimo: bool) {
        let primera = paquetes[en[0].0].0 as usize / PAGINA;
        for (n, &(k, uf)) in en.iter().enumerate() {
            let (desde, largo) = paquetes[k];
            let desde = desde as usize;
            let pagina = (desde / PAGINA).saturating_sub(primera) as u32;
            let mut t = iso::ITD_ACTIVO | largo << 16 | pagina << 12 | (desde % PAGINA) as u32;
            if ultimo && n + 1 == en.len() {
                t |= iso::ITD_IOC;
            }
            self.itds.poner(d, 1 + uf as usize, t);
        }
        for i in 0..7 {
            let desde = (primera + i) * PAGINA;
            let mut w = if desde < e.largo { e.datos.bus(desde) & !0xfff } else { 0 };
            w |= match i {
                0 => u32::from(p.datos.aparato) | p.datos.numero() << 8,
                1 => u32::from(e.entra) << 11 | p.datos.paquete() as u32,
                2 => p.datos.multiplo(),
                _ => 0,
            };
            self.itds.poner(d, 9 + i, w);
        }
    }

    /// Un siTD (3.4): un paquete por trama, partido en trozos de 188 bytes.
    fn escribir_sitd(&self, p: &PuntoIso, e: &Envio<'_>, d: Desc, (desde, largo): (u32, u32), ultimo: bool) {
        let (concentrador, puerto, _) = traductor(&p.datos);
        let ep = u32::from(e.entra) << 31
            | u32::from(puerto) << 24
            | u32::from(concentrador) << 16
            | p.datos.numero() << 8
            | u32::from(p.datos.aparato);
        let desde = desde as usize;
        let bus = if largo != 0 { e.datos.bus(desde) } else { 0 };
        let siguiente = if largo != 0 { e.datos.bus((desde / PAGINA + 1) * PAGINA) & !0xfff } else { 0 };
        // En las salidas, la posición (todo o principio) y cuántas partes.
        let partes = (largo as usize).div_ceil(BYTES_PARTIDOS).max(1) as u32;
        let posicion = if e.entra { 0 } else { u32::from(partes > 1) << 3 | partes };
        let mut estado = largo << 16 | iso::SITD_ACTIVO;
        if ultimo {
            estado |= iso::SITD_IOC;
        }
        self.sitds.poner(d, 1, ep);
        self.sitds.poner(d, 2, p.reserva.mascara_s | p.reserva.mascara_c << 8);
        self.sitds.poner(d, 3, estado);
        self.sitds.poner(d, 4, bus);
        self.sitds.poner(d, 5, siguiente | posicion);
        self.sitds.poner(d, 6, enlace::FIN);
    }

    pub fn examinar_iso(&mut self, t: &TrabajoIso) -> Option<Resultado> {
        let ahora = self.microtrama();
        let vencido = monotonico() > t.vence;
        // Se espera a que pase su trama: antes el controlador puede tenerlo.
        if !vencido && t.tds.iter().any(|td| distancia(td.uf, ahora, VUELTA_UF) < 9) {
            return None;
        }
        recoger();
        let mut salida: Vec<PaqueteIsocrono> = t
            .paquetes
            .iter()
            .map(|&(desplazamiento, _)| PaqueteIsocrono { desplazamiento, largo: 0, bien: false })
            .collect();
        let (mut primero, mut perdidos) = (None, 0usize);
        for td in &t.tds {
            for &(k, uf) in &td.paquetes {
                let pedido = t.paquetes[k].1;
                let (activo, falla, largo) = if td.partido {
                    let w = self.sitds.leer(td.d, 3);
                    let falla = if w & iso::SITD_DESBORDE != 0 {
                        Some(Fin::Desborde)
                    } else if w & iso::SITD_ERROR_BUFER != 0 {
                        Some(Fin::Bufer)
                    } else if w & (iso::SITD_ERR | iso::SITD_FALTO_MICROTRAMA) != 0 {
                        Some(Fin::Partida)
                    } else if w & iso::SITD_ERROR_TRANSACCION != 0 {
                        Some(Fin::Transaccion)
                    } else {
                        None
                    };
                    (w & iso::SITD_ACTIVO != 0, falla, pedido.saturating_sub((w >> 16) & 0x3ff))
                } else {
                    let w = self.itds.leer(td.d, 1 + uf as usize);
                    let falla = if w & iso::ITD_DESBORDE != 0 {
                        Some(Fin::Desborde)
                    } else if w & iso::ITD_ERROR_BUFER != 0 {
                        Some(Fin::Bufer)
                    } else if w & iso::ITD_ERROR_TRANSACCION != 0 {
                        Some(Fin::Transaccion)
                    } else {
                        None
                    };
                    // En una entrada el controlador deja lo que llegó.
                    let largo = if t.entra { (w >> 16) & 0xfff } else { pedido };
                    (w & iso::ITD_ACTIVO != 0, falla, largo.min(pedido))
                };
                if activo {
                    perdidos += 1;
                } else if let Some(f) = falla {
                    primero.get_or_insert(f);
                } else {
                    salida[k].largo = largo;
                    salida[k].bien = true;
                }
            }
        }
        let fin = if salida.iter().any(|p| p.bien) {
            Fin::Bien
        } else {
            primero.unwrap_or(Fin::Perdida)
        };
        let total = salida.iter().map(|p| p.largo as usize).sum();
        let mut r = Resultado::de(fin, perdidos as u32, total);
        r.paquetes = salida;
        r.trama = t.inicio;
        Some(r)
    }

    pub fn soltar_iso(&mut self, p: &mut PuntoIso, t: TrabajoIso) {
        for td in t.tds {
            let Some(i) = p.enlazados.iter().position(|&(_, d, partido)| (d, partido) == (td.d, td.partido)) else { continue };
            let (trama, d, partido) = p.enlazados.remove(i);
            self.sacar(trama, d, partido);
            self.isos = self.isos.saturating_sub(1);
            if partido {
                self.sitds.soltar(d);
            } else {
                self.itds.soltar(d);
            }
        }
        self.ajustar_horarios();
    }
}
