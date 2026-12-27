//! Los puntos de control, bulk e interrupción: un QH por punto y un TD por
//! paquete. La cola termina en un TD inactivo (el ficticio) donde empieza la
//! transferencia siguiente. El toggle lo lleva el programa.

use alloc::vec::Vec;

use controlador::familias::usb::{Fin, TipoPunto, Velocidad};
use controlador::pci::dma::{publicar, recoger};
use controlador::{Causa, Fallo};
use usb_anfitrion::memoria::Desc;
use usb_anfitrion::{DatosPunto, Envio, Resultado};

use crate::agenda::{CLASE_BULK, CLASE_CONTROL, CLASE_CONTROL_LENTO, Nodo, Reservado};
use crate::control::Uhci;
use crate::regs::{enlace, td};

pub struct Cola {
    pub datos: DatosPunto,
    qh: Desc,
    ficticio: Desc,
    reserva: Option<Reservado>,
    /// El de la próxima transferencia que se encole (0 o `td::TOGGLE`).
    toggle: u32,
    enlazada: bool,
}

struct Td {
    d: Desc,
    largo: u32,
    /// Son bytes de datos (no los de `SETUP` ni la confirmación).
    cuenta: bool,
}

pub struct TrabajoCola {
    tds: Vec<Td>,
    /// En un control, dónde está la confirmación.
    estado: Option<usize>,
    largo: usize,
    entra: bool,
    /// El primer TD de lo que venga detrás.
    despues: u32,
    /// Cuenta para la recuperación de ancho de banda.
    plena: bool,
}

fn fin_de(estado: u32) -> Fin {
    if estado & td::DESBORDE != 0 {
        Fin::Desborde
    } else if estado & td::ERROR_BUFER != 0 {
        Fin::Bufer
    } else if estado & (td::ERROR_BITS | td::ERROR_CRC) != 0 && estado >> td::ERRORES_DESDE & 3 == 0 {
        Fin::Transaccion
    } else {
        Fin::Rechazo
    }
}

impl Uhci {
    pub fn abrir_cola(&mut self, d: &DatosPunto) -> Result<Cola, Fallo> {
        let reserva = match d.punto.tipo {
            TipoPunto::Interrupcion => Some(self.reservar(d)?),
            _ => None,
        };
        let tomados = self.qhs.tomar().and_then(|q| match self.tds.tomar() {
            Ok(f) => Ok((q, f)),
            Err(e) => {
                self.qhs.soltar(q);
                Err(e)
            }
        });
        let (q, ficticio) = match tomados {
            Ok(x) => x,
            Err(e) => {
                if let Some(r) = reserva {
                    self.liberar(r);
                }
                return Err(e);
            }
        };
        self.tds.poner(ficticio, td::ENLACE, enlace::FIN);
        self.qhs.poner(q, 0, enlace::FIN);
        self.qhs.poner(q, 1, self.tds.bus(ficticio));
        let mut c = Cola { datos: *d, qh: q, ficticio, reserva, toggle: 0, enlazada: false };
        self.seguir_cola(&mut c);
        Ok(c)
    }

    pub fn seguir_cola(&mut self, c: &mut Cola) {
        if c.enlazada {
            return;
        }
        publicar();
        match c.reserva {
            Some(r) => {
                self.nodos.push(Nodo { qh: c.qh, periodo: r.periodo, fase: r.fase });
                self.tejer();
            }
            None => {
                let clase = match (c.datos.punto.tipo, c.datos.velocidad) {
                    (TipoPunto::Control, Velocidad::Baja) => CLASE_CONTROL_LENTO,
                    (TipoPunto::Control, _) => CLASE_CONTROL,
                    _ => CLASE_BULK,
                };
                self.enlazar_cola(c.qh, clase);
            }
        }
        c.enlazada = true;
    }

    pub fn parar_cola(&mut self, c: &mut Cola) {
        if !c.enlazada {
            return;
        }
        self.desenlazar_qh(c.qh);
        c.enlazada = false;
        recoger();
    }

    pub fn cerrar_cola(&mut self, mut c: Cola) {
        self.parar_cola(&mut c);
        if let Some(r) = c.reserva {
            self.liberar(r);
        }
        self.qhs.soltar(c.qh);
        self.tds.soltar(c.ficticio);
    }

    /// La cola se vacía y la secuencia sigue por el primer paquete que no salió.
    pub fn vaciar_cola(&mut self, c: &mut Cola) {
        self.parar_cola(c);
        let primero = self.qhs.leer(c.qh, 1);
        let ficticio = self.tds.bus(c.ficticio);
        if primero & enlace::FIN == 0
            && primero & enlace::DIRECCION != ficticio
            && let Some(d) = self.tds.por_bus(primero & enlace::DIRECCION)
        {
            c.toggle = self.tds.leer(d, td::PEDIDO) & td::TOGGLE;
        }
        self.qhs.poner(c.qh, 1, ficticio);
        self.seguir_cola(c);
    }

    pub fn secuencia_cero_cola(&mut self, c: &mut Cola) {
        c.toggle = 0;
    }

    pub fn redireccionar_cola(&mut self, c: &mut Cola, d: &DatosPunto) {
        // La dirección va en cada TD: basta con recordarla.
        c.datos = *d;
    }

    pub fn enviar_cola(&mut self, c: &mut Cola, e: &Envio<'_>) -> Result<TrabajoCola, Fallo> {
        struct Parte {
            pid: u32,
            toggle: u32,
            bus: u32,
            largo: u32,
            cuenta: bool,
        }
        let paquete = c.datos.paquete();
        let pid = if e.entra { td::PID_ENTRA } else { td::PID_SALE };
        let mut partes = Vec::new();
        let control = e.setup.is_some();
        let mut toggle = c.toggle;
        if let Some(setup) = e.setup {
            partes.push(Parte { pid: td::PID_SETUP, toggle: 0, bus: setup, largo: 8, cuenta: false });
            toggle = td::TOGGLE;
        }
        let mut desde = 0usize;
        while desde < e.largo {
            let largo = (e.largo - desde).min(paquete);
            partes.push(Parte { pid, toggle, bus: e.datos.bus(desde), largo: largo as u32, cuenta: true });
            toggle ^= td::TOGGLE;
            desde += largo;
        }
        let mut estado = None;
        if control {
            let pid = if e.entra && e.largo != 0 { td::PID_SALE } else { td::PID_ENTRA };
            estado = Some(partes.len());
            partes.push(Parte { pid, toggle: td::TOGGLE, bus: 0, largo: 0, cuenta: false });
        } else if e.largo == 0 || (e.vacio && e.largo % paquete == 0) {
            partes.push(Parte { pid, toggle, bus: 0, largo: 0, cuenta: false });
            toggle ^= td::TOGGLE;
        }

        if self.tds.disponibles() < partes.len() {
            return Err(Fallo::nuevo(Causa::Lleno, "no quedan descriptores TD"));
        }
        let mut ds = alloc::vec![c.ficticio];
        for _ in 0..partes.len() {
            match self.tds.tomar() {
                Ok(d) => ds.push(d),
                Err(f) => {
                    ds.drain(1..).for_each(|d| self.tds.soltar(d));
                    return Err(f);
                }
            }
        }
        let Some(nuevo) = ds.pop() else { return Err(Fallo::protocolo("la cola quedó sin TD ficticio")) };
        self.tds.poner(nuevo, td::ENLACE, enlace::FIN);
        let despues = self.tds.bus(nuevo);
        let profundidad = if c.reserva.is_none() { enlace::EN_PROFUNDIDAD } else { 0 };
        let lento = if c.datos.velocidad == Velocidad::Baja { td::LENTO } else { 0 };
        let ultimo_dato = partes.iter().rposition(|p| p.cuenta);
        let n = partes.len();
        let direccion = u32::from(c.datos.aparato) << 8 | c.datos.numero() << 15;
        for (i, p) in partes.iter().enumerate().rev() {
            let d = ds[i];
            let siguiente = ds.get(i + 1).map_or(despues, |&s| self.tds.bus(s));
            self.tds.poner(d, td::ENLACE, siguiente | profundidad);
            self.tds.poner(d, td::PEDIDO, td::pedir(p.largo as usize) | p.toggle | direccion | p.pid);
            self.tds.poner(d, td::BUFER, p.bus);
            let mut st = td::ACTIVO | td::TRES_ERRORES | lento;
            // Un corto antes del último paquete de datos detiene la cola.
            if p.cuenta && e.entra && Some(i) != ultimo_dato {
                st |= td::CORTO;
            }
            if i + 1 == n {
                st |= td::IOC;
            }
            // El primero es el que el controlador puede estar mirando: va al final.
            if i == 0 {
                publicar();
            }
            self.tds.poner(d, td::ESTADO, st);
        }
        c.ficticio = nuevo;
        if !control {
            c.toggle = toggle;
        }
        let plena = c.reserva.is_none() && c.datos.velocidad != Velocidad::Baja;
        if plena {
            self.pendientes_plena += 1;
            if self.pendientes_plena == 1 {
                self.tejer_colas();
            }
        }
        let tds = partes.iter().enumerate().map(|(i, p)| Td { d: ds[i], largo: p.largo, cuenta: p.cuenta }).collect();
        Ok(TrabajoCola { tds, estado, largo: e.largo, entra: e.entra, despues, plena })
    }

    pub fn examinar_cola(&mut self, c: &mut Cola, t: &TrabajoCola) -> Option<Resultado> {
        let (mut i, mut movidos) = (0, 0usize);
        while let Some(x) = t.tds.get(i) {
            let st = self.tds.leer(x.d, td::ESTADO);
            if st & td::ACTIVO != 0 {
                return None;
            }
            recoger();
            if st & td::CUALQUIER_ERROR != 0 {
                return Some(Resultado::de(fin_de(st), st >> 16 & 0xff, movidos));
            }
            let movido = td::movidos(st).min(x.largo);
            if x.cuenta {
                movidos += movido as usize;
            }
            if x.cuenta && t.entra && movido < x.largo && st & td::CORTO != 0 {
                // La cola quedó parada en este TD: se la adelanta.
                let parada = self.qhs.leer(c.qh, 1) & enlace::DIRECCION == self.tds.bus(x.d);
                if let Some(s) = t.estado {
                    if parada {
                        publicar();
                        self.qhs.poner(c.qh, 1, self.tds.bus(t.tds[s].d));
                    }
                    i = s;
                    continue;
                }
                if parada {
                    let toggle = self.tds.leer(x.d, td::PEDIDO) & td::TOGGLE ^ td::TOGGLE;
                    self.renumerar(c, t.despues, toggle);
                    publicar();
                    self.qhs.poner(c.qh, 1, t.despues);
                }
                return Some(Resultado::de(Fin::Corta, 0, movidos));
            }
            i += 1;
        }
        let fin = if t.entra && movidos < t.largo { Fin::Corta } else { Fin::Bien };
        Some(Resultado::de(fin, 0, movidos))
    }

    /// Vuelve a alternar el toggle de lo encolado desde `desde`, tras un corto.
    fn renumerar(&mut self, c: &mut Cola, desde: u32, mut toggle: u32) {
        let ficticio = self.tds.bus(c.ficticio);
        let mut bus = desde;
        while bus != ficticio {
            let Some(d) = self.tds.por_bus(bus) else { break };
            let pedido = self.tds.leer(d, td::PEDIDO) & !td::TOGGLE;
            self.tds.poner(d, td::PEDIDO, pedido | toggle);
            toggle ^= td::TOGGLE;
            bus = self.tds.leer(d, td::ENLACE) & enlace::DIRECCION;
        }
        c.toggle = toggle;
    }

    pub fn soltar_cola(&mut self, t: TrabajoCola) {
        for x in t.tds {
            self.tds.soltar(x.d);
        }
        if t.plena {
            self.pendientes_plena = self.pendientes_plena.saturating_sub(1);
            if self.pendientes_plena == 0 {
                self.tejer_colas();
            }
        }
    }
}
