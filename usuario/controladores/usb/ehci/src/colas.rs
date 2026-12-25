//! Los puntos de control, bulk e interrupción: un QH por punto y una cadena de
//! qTD. La cola termina siempre en un qTD inactivo (el ficticio) donde empieza
//! la transferencia siguiente, así se agrega sin parar el QH.

use alloc::vec::Vec;

use controlador::familias::usb::{Fin, TipoPunto, Velocidad};
use controlador::pci::dma::{publicar, recoger};
use controlador::{Causa, Fallo};
use usb_anfitrion::memoria::{Desc, PAGINA};
use usb_anfitrion::{DatosPunto, Envio, Resultado};

use crate::agenda::{Nodo, Reservado, traductor};
use crate::control::Ehci;
use crate::regs::{enlace, qh, token};

/// Lo que cubren las cinco páginas de un qTD.
const BYTES_QTD: usize = 5 * PAGINA;

pub struct Cola {
    pub datos: DatosPunto,
    qh: Desc,
    ficticio: Desc,
    reserva: Option<Reservado>,
    enlazada: bool,
}

struct Qtd {
    d: Desc,
    largo: u32,
    /// Son bytes de datos (no los de `SETUP` ni la confirmación).
    cuenta: bool,
}

pub struct TrabajoCola {
    qtds: Vec<Qtd>,
    /// En un control, dónde está la confirmación.
    estado: Option<usize>,
    largo: usize,
    entra: bool,
}

/// Cómo terminó un qTD detenido.
fn fin_de(t: u32, partido: bool) -> Fin {
    if t & token::DESBORDE != 0 {
        Fin::Desborde
    } else if t & token::ERROR_BUFER != 0 {
        Fin::Bufer
    } else if t & token::ERROR_TRANSACCION != 0 && t & token::TRES_ERRORES == 0 {
        Fin::Transaccion
    } else if t & token::FALTO_MICROTRAMA != 0 {
        if partido { Fin::Partida } else { Fin::Bufer }
    } else if partido && t & token::PING != 0 {
        // En las partidas ese bit es el `ERR` del traductor.
        Fin::Partida
    } else {
        Fin::Rechazo
    }
}

impl Ehci {
    pub fn abrir_cola(&mut self, d: &DatosPunto) -> Result<Cola, Fallo> {
        let reserva = match d.punto.tipo {
            TipoPunto::Interrupcion => Some(self.reservar(d)?),
            _ => None,
        };
        let tomados = self.qhs.tomar().and_then(|q| match self.qtds.tomar() {
            Ok(f) => Ok((q, f)),
            Err(e) => {
                self.qhs.soltar(q);
                Err(e)
            }
        });
        let (q, ficticio) = match tomados {
            Ok(x) => x,
            Err(e) => {
                if let Some(r) = &reserva {
                    self.liberar(r);
                }
                return Err(e);
            }
        };
        self.vaciar_qtd(ficticio);
        let mut cola = Cola { datos: *d, qh: q, ficticio, reserva, enlazada: false };
        self.escribir_qh(&cola);
        self.qhs.poner(q, qh::SIGUIENTE, self.qtds.bus(ficticio));
        self.qhs.poner(q, qh::ALTERNATIVO, enlace::FIN);
        self.seguir_cola(&mut cola);
        Ok(cola)
    }

    fn vaciar_qtd(&self, d: Desc) {
        self.qtds.limpiar(d);
        self.qtds.poner(d, 0, enlace::FIN);
        self.qtds.poner(d, 1, enlace::FIN);
    }

    /// Las características y capacidades del QH (3.6.2 y 3.6.3).
    fn escribir_qh(&self, c: &Cola) {
        let d = &c.datos;
        let control = d.punto.tipo == TipoPunto::Control;
        let alta = d.velocidad == Velocidad::Alta;
        let velocidad = match d.velocidad {
            Velocidad::Completa => 0,
            Velocidad::Baja => 1,
            _ => 2,
        };
        let mut car = u32::from(d.aparato) | d.numero() << 8 | velocidad << 12 | (d.paquete() as u32) << 16;
        if control {
            car |= qh::CONTROL_DE_TOGGLE;
            if !alta {
                car |= qh::CONTROL_LENTO;
            }
        }
        // Reintentos seguidos ante NAK: solo en lo asíncrono de alta velocidad.
        if alta && !d.periodico() {
            car |= 4 << 28;
        }
        let multiplo = if alta && d.periodico() { d.multiplo() } else { 1 };
        let mut cap = multiplo << 30;
        if !alta {
            let (concentrador, puerto, _) = traductor(d);
            cap |= u32::from(concentrador) << 16 | u32::from(puerto) << 23;
        }
        if let Some(r) = &c.reserva {
            cap |= r.mascara_s | r.mascara_c << 8;
        }
        self.qhs.poner(c.qh, qh::CARACTERISTICAS, car);
        self.qhs.poner(c.qh, qh::CAPACIDADES, cap);
    }

    pub fn seguir_cola(&mut self, c: &mut Cola) {
        if c.enlazada {
            return;
        }
        publicar();
        match &c.reserva {
            Some(r) => {
                let periodo = (r.periodo_uf / 8).max(1);
                let fase = (r.fase_uf / 8) % periodo;
                self.enlazar_periodico(Nodo { qh: c.qh, periodo, fase });
            }
            None => self.enlazar_asincrono(c.qh),
        }
        c.enlazada = true;
    }

    pub fn parar_cola(&mut self, c: &mut Cola) -> Result<(), Fallo> {
        if !c.enlazada {
            return Ok(());
        }
        if c.reserva.is_some() {
            self.desenlazar_periodico(c.qh);
        } else {
            self.desenlazar_asincrono(c.qh)?;
        }
        c.enlazada = false;
        recoger();
        Ok(())
    }

    pub fn cerrar_cola(&mut self, mut c: Cola) {
        if self.parar_cola(&mut c).is_err() {
            return;
        }
        if let Some(r) = &c.reserva {
            self.liberar(r);
        }
        self.qhs.soltar(c.qh);
        self.qtds.soltar(c.ficticio);
    }

    pub fn redireccionar_cola(&mut self, c: &mut Cola, d: &DatosPunto) -> Result<(), Fallo> {
        self.parar_cola(c)?;
        c.datos = *d;
        self.escribir_qh(c);
        self.seguir_cola(c);
        Ok(())
    }

    /// Deja la ventana como recién abierta, con la secuencia que tenía.
    pub fn vaciar_cola(&mut self, c: &mut Cola) {
        if self.parar_cola(c).is_err() {
            return;
        }
        let secuencia = self.qhs.leer(c.qh, qh::TOKEN) & (token::DATA1 | token::PING);
        self.qhs.poner(c.qh, qh::ACTUAL, 0);
        self.qhs.poner(c.qh, qh::SIGUIENTE, self.qtds.bus(c.ficticio));
        self.qhs.poner(c.qh, qh::ALTERNATIVO, enlace::FIN);
        for p in qh::PAGINAS..qh::PAGINAS + 10 {
            self.qhs.poner(c.qh, p, 0);
        }
        self.qhs.poner(c.qh, qh::TOKEN, secuencia);
        self.seguir_cola(c);
    }

    pub fn secuencia_cero_cola(&mut self, c: &mut Cola) {
        if self.parar_cola(c).is_err() {
            return;
        }
        let t = self.qhs.leer(c.qh, qh::TOKEN) & !(token::DATA1 | token::PING);
        self.qhs.poner(c.qh, qh::TOKEN, t);
        self.seguir_cola(c);
    }

    pub fn enviar_cola(&mut self, c: &mut Cola, e: &Envio<'_>) -> Result<TrabajoCola, Fallo> {
        struct Parte {
            pid: u32,
            data1: bool,
            desde: usize,
            largo: usize,
            setup: Option<u32>,
        }
        let paquete = c.datos.paquete();
        let pid = if e.entra { token::PID_ENTRA } else { token::PID_SALE };
        let mut partes = Vec::new();
        if let Some(setup) = e.setup {
            partes.push(Parte { pid: token::PID_SETUP, data1: false, desde: 0, largo: 8, setup: Some(setup) });
        }
        // Los datos de un control empiezan en DATA1.
        let (mut desde, mut data1) = (0usize, true);
        while desde < e.largo {
            let cabe = BYTES_QTD - e.datos.bus(desde) as usize % PAGINA;
            let resto = e.largo - desde;
            let largo = if resto <= cabe { resto } else { cabe - cabe % paquete };
            partes.push(Parte { pid, data1, desde, largo, setup: None });
            data1 ^= largo.div_ceil(paquete) % 2 == 1;
            desde += largo;
        }
        let mut estado = None;
        if e.setup.is_some() {
            let pid = if e.entra && e.largo != 0 { token::PID_SALE } else { token::PID_ENTRA };
            estado = Some(partes.len());
            partes.push(Parte { pid, data1: true, desde: 0, largo: 0, setup: None });
        } else if e.largo == 0 || (e.vacio && e.largo % paquete == 0) {
            partes.push(Parte { pid, data1: false, desde: 0, largo: 0, setup: None });
        }

        // El primero es el ficticio de ahora; hacen falta los demás y uno nuevo.
        if self.qtds.disponibles() < partes.len() {
            return Err(Fallo::nuevo(Causa::Lleno, "no quedan descriptores qTD"));
        }
        let mut ds = alloc::vec![c.ficticio];
        for _ in 0..partes.len() {
            match self.qtds.tomar() {
                Ok(d) => ds.push(d),
                Err(f) => {
                    ds.drain(1..).for_each(|d| self.qtds.soltar(d));
                    return Err(f);
                }
            }
        }
        let Some(nuevo) = ds.pop() else { return Err(Fallo::protocolo("la cola quedó sin qTD ficticio")) };
        self.vaciar_qtd(nuevo);
        let bus_nuevo = self.qtds.bus(nuevo);
        let bus_estado = estado.map(|i| self.qtds.bus(ds[i]));
        let n = partes.len();
        for (i, p) in partes.iter().enumerate().rev() {
            let d = ds[i];
            self.qtds.poner(d, 0, ds.get(i + 1).map_or(bus_nuevo, |&s| self.qtds.bus(s)));
            // Con un paquete corto, los datos de un control saltan a la
            // confirmación y lo demás a la transferencia siguiente.
            let de_datos = p.setup.is_none() && estado != Some(i);
            let alternativo = bus_estado.filter(|_| de_datos).unwrap_or(bus_nuevo);
            self.qtds.poner(d, 1, alternativo);
            for k in 0..5 {
                let dir = match p.setup {
                    Some(s) if k == 0 => s,
                    None if k == 0 && p.largo != 0 => e.datos.bus(p.desde),
                    None if k * PAGINA < p.desde % PAGINA + p.largo => e.datos.bus(p.desde - p.desde % PAGINA + k * PAGINA),
                    _ => 0,
                };
                self.qtds.poner(d, 3 + k, dir);
                self.qtds.poner(d, 8 + k, 0);
            }
            let mut t = token::ACTIVO | token::TRES_ERRORES | p.pid | (p.largo as u32) << token::LARGO_DESDE;
            if p.data1 {
                t |= token::DATA1;
            }
            if i + 1 == n {
                t |= token::IOC;
            }
            // El primero es el que el controlador puede estar mirando: su
            // token va al final.
            if i == 0 {
                publicar();
            }
            self.qtds.poner(d, 2, t);
        }
        c.ficticio = nuevo;
        let qtds = partes
            .iter()
            .enumerate()
            .map(|(i, p)| Qtd { d: ds[i], largo: p.largo as u32, cuenta: p.setup.is_none() && estado != Some(i) })
            .collect();
        Ok(TrabajoCola { qtds, estado, largo: e.largo, entra: e.entra })
    }

    pub fn examinar_cola(&mut self, c: &Cola, t: &TrabajoCola) -> Option<Resultado> {
        let partido = c.datos.velocidad != Velocidad::Alta;
        let (mut i, mut movidos) = (0, 0usize);
        while let Some(q) = t.qtds.get(i) {
            let mut estado = self.qtds.leer(q.d, 2);
            if estado & token::ACTIVO != 0 {
                // Un QH detenido sobre este qTD cuenta aunque no lo haya escrito.
                let ventana = self.qhs.leer(c.qh, qh::TOKEN);
                let actual = self.qhs.leer(c.qh, qh::ACTUAL) & !0x1f;
                if ventana & (token::ACTIVO | token::DETENIDO) != token::DETENIDO || actual != self.qtds.bus(q.d) {
                    return None;
                }
                estado = ventana;
            }
            recoger();
            let queda = (estado >> token::LARGO_DESDE) & 0x7fff;
            if q.cuenta {
                movidos += q.largo.saturating_sub(queda) as usize;
            }
            if estado & token::DETENIDO != 0 {
                return Some(Resultado::de(fin_de(estado, partido), estado & 0xff, movidos));
            }
            if q.cuenta && t.entra && queda != 0 {
                match t.estado {
                    Some(s) if i < s => {
                        i = s;
                        continue;
                    }
                    _ => return Some(Resultado::de(Fin::Corta, 0, movidos)),
                }
            }
            i += 1;
        }
        let fin = if t.entra && movidos < t.largo { Fin::Corta } else { Fin::Bien };
        Some(Resultado::de(fin, 0, movidos))
    }

    pub fn soltar_cola(&mut self, t: TrabajoCola) {
        for q in t.qtds {
            self.qtds.soltar(q.d);
        }
    }
}
