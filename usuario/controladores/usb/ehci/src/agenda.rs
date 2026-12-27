//! Los dos horarios: la lista circular asíncrona (control y bulk) y la lista de
//! tramas (interrupción e isócronas), con el reparto del tiempo periódico.

use alloc::format;
use alloc::vec::Vec;

use controlador::familias::usb::{TipoPunto, Velocidad, tiempo_bus};
use controlador::pci::dma::{barrera, publicar};
use controlador::{Causa, Fallo, espera};
use usb_anfitrion::DatosPunto;
use usb_anfitrion::memoria::Desc;
use usb_anfitrion::periodico::{Reparto, arbol, intervalo_uf, potencia_abajo};

use crate::control::Ehci;
use crate::regs::{self, cmd, enlace, qh, sts};

/// Entradas de la lista de tramas.
pub const TRAMAS: usize = 1024;
/// Microtramas y tramas que abarca el reparto; un periodo más largo se atiende
/// cada tanto como esto.
pub const MICROTRAMAS_REPARTO: usize = 512;
const TRAMAS_TT: usize = 32;
/// Bytes de plena velocidad que caben en una microtrama.
pub const BYTES_PARTIDOS: usize = 188;

/// Un QH del horario periódico.
pub struct Nodo {
    pub qh: Desc,
    /// En tramas.
    pub periodo: u32,
    pub fase: u32,
}

/// El tiempo que ocupa un punto periódico.
pub struct Reservado {
    /// En microtramas: (periodo, fase, ns).
    hs: Vec<(u32, u32, u32)>,
    /// Del traductor: (concentrador, puerto, periodo y fase en tramas, ns).
    tt: Option<(u8, u8, u32, u32, u32)>,
    /// Periodo y fase en microtramas en que empieza.
    pub periodo_uf: u32,
    pub fase_uf: u32,
    pub mascara_s: u32,
    pub mascara_c: u32,
}

/// Lo que ocupan los traductores, uno por concentrador o por puerto.
pub struct Traductor {
    concentrador: u8,
    puerto: u8,
    reparto: Reparto,
}

/// El traductor de un aparato lento: (dirección del concentrador, su puerto) y
/// la clave con que se cuenta su tiempo. Sin concentrador en medio es el propio
/// del controlador, con dirección 0 y el puerto raíz.
pub fn traductor(d: &DatosPunto) -> (u8, u8, (u8, u8)) {
    match d.tt {
        Some(t) => (t.direccion, t.puerto, (t.ranura, if t.multiple { t.puerto } else { 0 })),
        None => (0, d.puerto_raiz, (0, 0)),
    }
}

fn lleno(que: &str) -> Fallo {
    Fallo::nuevo(Causa::Lleno, format!("no queda ancho de banda periódico {}", que))
}

impl Ehci {
    /// Reserva el tiempo de un punto de interrupción o isócrono.
    pub fn reservar(&mut self, d: &DatosPunto) -> Result<Reservado, Fallo> {
        if d.velocidad == Velocidad::Alta { self.reservar_alta(d) } else { self.reservar_partido(d) }
    }

    fn reservar_alta(&mut self, d: &DatosPunto) -> Result<Reservado, Fallo> {
        let iso = d.punto.tipo == TipoPunto::Isocrono;
        let periodo = self.reparto.periodo(intervalo_uf(d));
        let bytes = d.paquete() as u32 * d.multiplo();
        let costo = tiempo_bus::transaccion_ns(Velocidad::Alta, d.entra(), iso, bytes);
        let fase = self
            .reparto
            .elegir(periodo, costo, tiempo_bus::MAX_MICROTRAMA_NS)
            .ok_or_else(|| lleno("en las microtramas"))?;
        self.reparto.sumar(periodo, fase, costo);
        // Un periodo menor que una trama se repite dentro de ella.
        let mascara_s = (fase % 8..8).step_by(periodo.min(8) as usize).fold(0, |m, u| m | 1 << u);
        Ok(Reservado {
            hs: alloc::vec![(periodo, fase, costo)],
            tt: None,
            periodo_uf: periodo,
            fase_uf: fase,
            mascara_s,
            mascara_c: 0,
        })
    }

    /// Plena y baja velocidad: el tiempo va en la trama del traductor y, en el
    /// bus rápido, en las microtramas de las partes (USB 2.0, 11.18).
    fn reservar_partido(&mut self, d: &DatosPunto) -> Result<Reservado, Fallo> {
        let iso = d.punto.tipo == TipoPunto::Isocrono;
        let (_, _, clave) = traductor(d);
        let periodo = potencia_abajo(intervalo_uf(d) / 8).min(TRAMAS_TT as u32);
        let bytes = d.paquete();
        let pensar = u32::from(d.tt.map_or(0, |t| t.pensar)) * 667 + 667;
        let costo_tt = tiempo_bus::transaccion_ns(d.velocidad, d.entra(), iso, bytes as u32) + pensar;
        let i = match self.traductores.iter().position(|t| (t.concentrador, t.puerto) == clave) {
            Some(i) => i,
            None => {
                self.traductores.push(Traductor {
                    concentrador: clave.0,
                    puerto: clave.1,
                    reparto: Reparto::nuevo(TRAMAS_TT),
                });
                self.traductores.len() - 1
            }
        };
        let reparto = &self.traductores[i].reparto;
        let fase = reparto
            .elegir(periodo, costo_tt, tiempo_bus::MAX_TRAMA_NS)
            .ok_or_else(|| lleno("en el traductor del concentrador"))?;
        // La microtrama en que le tocaría empezar, después de lo que ya hay.
        let prevista = reparto.carga_de(periodo, fase) / 125_000;
        let trozos = bytes.div_ceil(BYTES_PARTIDOS).max(1) as u32;
        let mascaras = |y: u32| -> Option<(u32, u32)> {
            match (iso, d.entra()) {
                // Varias partes seguidas y ninguna confirmación.
                // Ninguna sale en la última microtrama.
                (true, false) => (y + trozos <= 7).then(|| (((1 << trozos) - 1) << y, 0)),
                (true, true) => (y + 2 + trozos <= 7).then(|| (1 << y, ((1 << (trozos + 1)) - 1) << (y + 2))),
                // Interrupción: tres confirmaciones desde dos microtramas después.
                (false, _) => (y <= 3).then(|| (1 << y, 0b111 << (y + 2))),
            }
        };
        let costo_parte = tiempo_bus::transaccion_ns(Velocidad::Alta, d.entra(), iso, bytes.min(BYTES_PARTIDOS) as u32);
        let periodo_uf = periodo * 8;
        let mejor = (0..6u32)
            .filter_map(|y| {
                let (s, c) = mascaras(y)?;
                let mut peor = 0;
                for u in 0..8 {
                    if (s | c) & 1 << u != 0 {
                        peor = peor.max(self.reparto.carga_de(periodo_uf, fase * 8 + u));
                    }
                }
                (peor.saturating_add(costo_parte) <= tiempo_bus::MAX_MICROTRAMA_NS)
                    .then_some((y.abs_diff(prevista), peor, y, s, c))
            })
            .min();
        let Some((_, _, y, mascara_s, mascara_c)) = mejor else {
            return Err(lleno("para las transacciones partidas (un isócrono de entrada de plena velocidad llega a 940 bytes)"));
        };
        let mut hs = Vec::new();
        for u in 0..8 {
            if (mascara_s | mascara_c) & 1 << u != 0 {
                self.reparto.sumar(periodo_uf, fase * 8 + u, costo_parte);
                hs.push((periodo_uf, fase * 8 + u, costo_parte));
            }
        }
        self.traductores[i].reparto.sumar(periodo, fase, costo_tt);
        Ok(Reservado {
            hs,
            tt: Some((clave.0, clave.1, periodo, fase, costo_tt)),
            periodo_uf,
            fase_uf: fase * 8 + y,
            mascara_s,
            mascara_c,
        })
    }

    pub fn liberar(&mut self, r: &Reservado) {
        for &(periodo, fase, costo) in &r.hs {
            self.reparto.restar(periodo, fase, costo);
        }
        if let Some((concentrador, puerto, periodo, fase, costo)) = r.tt
            && let Some(t) = self.traductores.iter_mut().find(|t| (t.concentrador, t.puerto) == (concentrador, puerto))
        {
            t.reparto.restar(periodo, fase, costo);
        }
    }

    /// Enciende o apaga los horarios según haya algo en ellos y espera a que el
    /// controlador lo siga (hasta entonces no se puede volver a cambiar).
    pub fn ajustar_horarios(&mut self) {
        if !self.corriendo {
            return;
        }
        let mut orden = self.leer_op(regs::USBCMD) & !(cmd::ASINCRONO | cmd::PERIODICO | cmd::IAAD);
        let asincrono = !self.asincronas.is_empty();
        let periodico = !self.nodos.is_empty() || self.isos != 0;
        if asincrono {
            orden |= cmd::ASINCRONO;
        }
        if periodico {
            orden |= cmd::PERIODICO;
        }
        if orden == self.leer_op(regs::USBCMD) {
            return;
        }
        self.escribir_op(regs::USBCMD, orden);
        let esperado = if asincrono { sts::ASINCRONO } else { 0 } | if periodico { sts::PERIODICO } else { 0 };
        if !espera::hasta(20_000, || self.leer_op(regs::USBSTS) & (sts::ASINCRONO | sts::PERIODICO) == esperado) {
            let e = self.leer_op(regs::USBSTS);
            self.diario.avisar(format!("los horarios no siguieron a USBCMD {:#010x} (USBSTS {:#010x})", orden, e));
        }
    }

    pub fn enlazar_asincrono(&mut self, q: Desc) {
        let siguiente = self.qhs.leer(self.cabeza, qh::HORIZONTAL);
        self.qhs.poner(q, qh::HORIZONTAL, siguiente);
        publicar();
        self.qhs.poner(self.cabeza, qh::HORIZONTAL, self.qhs.bus(q) | enlace::QH);
        self.asincronas.insert(0, q);
        self.ajustar_horarios();
    }

    /// Lo saca y espera a que el controlador suelte lo que tenía en memoria.
    pub fn desenlazar_asincrono(&mut self, q: Desc) -> Result<(), Fallo> {
        let Some(i) = self.asincronas.iter().position(|&x| x == q) else { return Ok(()) };
        let anterior = if i == 0 { self.cabeza } else { self.asincronas[i - 1] };
        self.qhs.poner(anterior, qh::HORIZONTAL, self.qhs.leer(q, qh::HORIZONTAL));
        self.asincronas.remove(i);
        barrera();
        if !self.corriendo {
            return Ok(());
        }
        if self.asincronas.is_empty() {
            self.ajustar_horarios();
            return Ok(());
        }
        // Algunos escriben la ventana después del primer aviso: van dos.
        for _ in 0..2 {
            self.timbre()?;
        }
        if self.confirmar_quieto {
            // Los de AMD y ATI siguen usando un QH activo un rato más: se espera
            // a que pasen 2 ms sin que lo cambien.
            let mut antes = (0, 0);
            espera::hasta(20_000, || {
                let ahora = (self.qhs.leer(q, qh::ACTUAL), self.qhs.leer(q, qh::TOKEN));
                let quieto = ahora == antes;
                antes = ahora;
                if !quieto {
                    espera::pausa_ms(2);
                }
                quieto
            });
        }
        Ok(())
    }

    fn timbre(&mut self) -> Result<(), Fallo> {
        self.escribir_op(regs::USBSTS, sts::IAA);
        let orden = self.leer_op(regs::USBCMD);
        self.escribir_op(regs::USBCMD, orden | cmd::IAAD);
        // Los hay que apagan el timbre sin encender el aviso, y al revés.
        let bien = espera::hasta(100_000, || {
            self.leer_op(regs::USBSTS) & sts::IAA != 0 || self.leer_op(regs::USBCMD) & cmd::IAAD == 0
        });
        self.escribir_op(regs::USBSTS, sts::IAA);
        if bien {
            return Ok(());
        }
        Err(Fallo::plazo(&format!(
            "que suelte un QH (USBCMD {:#010x}, USBSTS {:#010x})",
            self.leer_op(regs::USBCMD),
            self.leer_op(regs::USBSTS)
        )))
    }

    pub fn enlazar_periodico(&mut self, nodo: Nodo) {
        self.nodos.push(nodo);
        self.tejer();
        self.ajustar_horarios();
    }

    pub fn desenlazar_periodico(&mut self, q: Desc) {
        let Some(i) = self.nodos.iter().position(|n| n.qh == q) else { return };
        self.nodos.remove(i);
        self.tejer();
        self.esperar_tramas(2);
        self.ajustar_horarios();
    }

    /// Vuelve a escribir los enlaces periódicos, de atrás hacia adelante para
    /// que el controlador siempre vea listas enteras.
    pub fn tejer(&mut self) {
        let formas: Vec<(u32, u32, bool)> = self.nodos.iter().map(|n| (n.periodo, n.fase, false)).collect();
        let a = arbol(&formas, TRAMAS);
        let final_ = self.qhs.bus(self.fondo) | enlace::QH;
        for &i in a.orden.iter().rev() {
            let s = a.siguiente[i].map_or(final_, |j| self.qhs.bus(self.nodos[j].qh) | enlace::QH);
            self.qhs.poner(self.nodos[i].qh, qh::HORIZONTAL, s);
        }
        publicar();
        for (f, cabeza) in a.cabezas.iter().enumerate() {
            self.cabezas[f] = cabeza.map_or(final_, |i| self.qhs.bus(self.nodos[i].qh) | enlace::QH);
            self.tejer_trama(f);
        }
    }

    /// Una entrada de la lista: sus isócronas delante y después los QH.
    pub fn tejer_trama(&mut self, f: usize) {
        let mut sigue = self.cabezas[f];
        for i in (0..self.iso_en[f].len()).rev() {
            let (d, partido) = self.iso_en[f][i];
            let (pozo, tipo) = if partido { (&self.sitds, enlace::SITD) } else { (&self.itds, enlace::ITD) };
            pozo.poner(d, 0, sigue);
            sigue = pozo.bus(d) | tipo;
        }
        publicar();
        self.lista.escribir(f * 4, sigue);
    }

    /// Espera a que el controlador pase `n` tramas.
    pub fn esperar_tramas(&self, n: u32) {
        if !self.corriendo || self.leer_op(regs::USBCMD) & cmd::CORRER == 0 {
            return;
        }
        let inicio = self.microtrama();
        espera::hasta(u64::from(n + 2) * 1000, || {
            usb_anfitrion::periodico::distancia(inicio, self.microtrama(), crate::control::VUELTA_UF).unsigned_abs() >= n * 8
        });
    }
}
