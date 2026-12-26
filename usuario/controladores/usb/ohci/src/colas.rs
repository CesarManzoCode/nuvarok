//! Los puntos (un ED cada uno) y los TD de control, bulk e interrupción. La
//! cola de un ED termina en un TD vacío (el ficticio) al que apunta `TailP`: ahí
//! se arma la transferencia siguiente y adelantar `TailP` la entrega.

use alloc::vec::Vec;

use controlador::familias::usb::{Fin, TipoPunto, Velocidad};
use controlador::pci::dma::{publicar, recoger};
use controlador::{Causa, Fallo};
use usb_anfitrion::memoria::{Desc, PAGINA};
use usb_anfitrion::{DatosPunto, Envio, Resultado};

use crate::agenda::Reservado;
use crate::control::Ohci;
use crate::iso::TrabajoIso;
use crate::regs::{codigo, ed, td};

pub struct Punto {
    pub datos: DatosPunto,
    pub ed: Desc,
    pub ficticio: Desc,
    pub reserva: Option<Reservado>,
    /// En isócronos, la trama que sigue a lo último programado.
    pub proximo: Option<u32>,
}

impl Punto {
    pub fn isocrono(&self) -> bool {
        self.datos.punto.tipo == TipoPunto::Isocrono
    }
}

pub struct Td {
    pub d: Desc,
    /// Primer byte y largo, para saber cuánto se movió.
    inicio: u32,
    largo: u32,
    /// Son bytes de datos (no los de `SETUP` ni la confirmación).
    cuenta: bool,
}

pub enum Trabajo {
    Cola(TrabajoCola),
    Iso(TrabajoIso),
}

pub struct TrabajoCola {
    tds: Vec<Td>,
    /// En un control, dónde está la confirmación.
    estado: Option<usize>,
    largo: usize,
    entra: bool,
    /// El primer TD de lo que venga detrás.
    despues: u32,
}

fn fin_de(c: u32) -> Fin {
    match c {
        codigo::RECHAZO => Fin::Rechazo,
        codigo::DESBORDE => Fin::Desborde,
        codigo::BUFER_LLENO | codigo::BUFER_VACIO => Fin::Bufer,
        1 | 2 | 3 | 5 | 6 | 7 => Fin::Transaccion,
        _ => Fin::Otro,
    }
}

impl Ohci {
    pub fn abrir_punto(&mut self, d: &DatosPunto) -> Result<Punto, Fallo> {
        let tipo = d.punto.tipo;
        let reserva = if d.periodico() { Some(self.reservar(d)?) } else { None };
        let iso = tipo == TipoPunto::Isocrono;
        let tomados = self.eds.tomar().and_then(|e| {
            let f = if iso { self.itds.tomar() } else { self.tds.tomar() };
            match f {
                Ok(f) => Ok((e, f)),
                Err(x) => {
                    self.eds.soltar(e);
                    Err(x)
                }
            }
        });
        let (e, ficticio) = match tomados {
            Ok(x) => x,
            Err(x) => {
                if let Some(r) = reserva {
                    self.liberar(r);
                }
                return Err(x);
            }
        };
        let p = Punto { datos: *d, ed: e, ficticio, reserva, proximo: None };
        let bus = self.bus_de(&p, ficticio);
        self.eds.poner(e, ed::CARACTERISTICAS, caracteristicas(d));
        self.eds.poner(e, ed::FINAL, bus);
        self.eds.poner(e, ed::PRIMERO, bus);
        self.enlazar(tipo, e, reserva);
        Ok(p)
    }

    pub fn bus_de(&self, p: &Punto, d: Desc) -> u32 {
        if p.isocrono() { self.itds.bus(d) } else { self.tds.bus(d) }
    }

    pub fn cerrar_punto(&mut self, mut p: Punto) {
        self.parar_punto(&mut p);
        self.desenlazar(p.datos.punto.tipo, p.ed);
        if let Some(r) = p.reserva {
            self.liberar(r);
        }
        self.eds.soltar(p.ed);
        if p.isocrono() {
            self.itds.soltar(p.ficticio);
        } else {
            self.tds.soltar(p.ficticio);
        }
    }

    /// Con `sKip` y una trama de por medio, el controlador ya no lo toca.
    pub fn parar_punto(&mut self, p: &mut Punto) {
        let car = self.eds.leer(p.ed, ed::CARACTERISTICAS);
        if car & ed::SALTAR == 0 {
            self.eds.poner(p.ed, ed::CARACTERISTICAS, car | ed::SALTAR);
            publicar();
            self.esperar_tramas(1);
        }
        recoger();
        if p.isocrono() {
            return;
        }
        // Un TD a medias guarda su toggle; se pasa al ED.
        let primero = self.eds.leer(p.ed, ed::PRIMERO);
        if let Some(t) = self.tds.por_bus(primero & !0xf) {
            let w = self.tds.leer(t, 0);
            if w & td::TOGGLE_PROPIO != 0 && t != p.ficticio {
                let toggle = if w & 1 << 24 != 0 { ed::TOGGLE } else { 0 };
                self.eds.poner(p.ed, ed::PRIMERO, primero & !ed::TOGGLE | toggle);
            }
        }
    }

    pub fn seguir_punto(&mut self, p: &mut Punto) {
        publicar();
        let car = self.eds.leer(p.ed, ed::CARACTERISTICAS);
        self.eds.poner(p.ed, ed::CARACTERISTICAS, car & !ed::SALTAR);
        publicar();
        self.hay_trabajo(p.datos.punto.tipo);
    }

    pub fn redireccionar_punto(&mut self, p: &mut Punto, d: &DatosPunto) {
        self.parar_punto(p);
        p.datos = *d;
        self.eds.poner(p.ed, ed::CARACTERISTICAS, caracteristicas(d) | ed::SALTAR);
        self.seguir_punto(p);
    }

    pub fn vaciar_punto(&mut self, p: &mut Punto) {
        self.parar_punto(p);
        let toggle = self.eds.leer(p.ed, ed::PRIMERO) & ed::TOGGLE;
        let bus = self.bus_de(p, p.ficticio);
        self.eds.poner(p.ed, ed::PRIMERO, bus | toggle);
        self.seguir_punto(p);
    }

    pub fn secuencia_cero_punto(&mut self, p: &mut Punto) {
        self.parar_punto(p);
        let primero = self.eds.leer(p.ed, ed::PRIMERO);
        self.eds.poner(p.ed, ed::PRIMERO, primero & !ed::TOGGLE);
        self.seguir_punto(p);
    }

    pub fn enviar_cola(&mut self, p: &mut Punto, e: &Envio<'_>) -> Result<TrabajoCola, Fallo> {
        struct Parte {
            palabra: u32,
            /// Dirección del primer byte y del último.
            desde: u32,
            hasta: u32,
            largo: u32,
            cuenta: bool,
        }
        let paquete = p.datos.paquete();
        let pid = if e.entra { td::PID_ENTRA } else { td::PID_SALE };
        let mut partes = Vec::new();
        if let Some(setup) = e.setup {
            let hasta = setup.wrapping_add(7);
            partes.push(Parte { palabra: td::PID_SETUP | td::DATA0, desde: setup, hasta, largo: 8, cuenta: false });
        }
        let mut desde = 0usize;
        while desde < e.largo {
            // Un TD toca como mucho dos páginas.
            let cabe = 2 * PAGINA - e.datos.bus(desde) as usize % PAGINA;
            let resto = e.largo - desde;
            let largo = if resto <= cabe { resto } else { cabe - cabe % paquete };
            let mut palabra = pid;
            // Los datos de un control empiezan en DATA1 y siguen con el del ED.
            if e.setup.is_some() && desde == 0 {
                palabra |= td::DATA1;
            }
            if desde + largo == e.largo {
                palabra |= td::REDONDEO;
            }
            // El último byte puede estar en una página que no sigue a la primera.
            let (primero, hasta) = (e.datos.bus(desde), e.datos.bus(desde + largo - 1));
            partes.push(Parte { palabra, desde: primero, hasta, largo: largo as u32, cuenta: true });
            desde += largo;
        }
        let mut estado = None;
        if e.setup.is_some() {
            let pid = if e.entra && e.largo != 0 { td::PID_SALE } else { td::PID_ENTRA };
            estado = Some(partes.len());
            let palabra = pid | td::DATA1 | td::REDONDEO;
            partes.push(Parte { palabra, desde: 0, hasta: 0, largo: 0, cuenta: false });
        } else if e.largo == 0 || (e.vacio && e.largo % paquete == 0) {
            partes.push(Parte { palabra: pid | td::REDONDEO, desde: 0, hasta: 0, largo: 0, cuenta: false });
        }

        if self.tds.disponibles() < partes.len() {
            return Err(Fallo::nuevo(Causa::Lleno, "no quedan descriptores TD"));
        }
        let mut ds = alloc::vec![p.ficticio];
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
        let n = partes.len();
        for (i, parte) in partes.iter().enumerate() {
            let d = ds[i];
            let interrumpe = if i + 1 == n { 0 } else { td::SIN_INTERRUPCION };
            let palabra = parte.palabra | interrumpe << td::INTERRUPCION_DESDE | td::SIN_TOCAR;
            self.tds.poner(d, 0, palabra);
            // Sin datos, las dos direcciones en cero.
            self.tds.poner(d, 1, parte.desde);
            self.tds.poner(d, 2, ds.get(i + 1).map_or(self.tds.bus(nuevo), |&s| self.tds.bus(s)));
            self.tds.poner(d, 3, parte.hasta);
        }
        publicar();
        let despues = self.tds.bus(nuevo);
        self.eds.poner(p.ed, ed::FINAL, despues);
        p.ficticio = nuevo;
        publicar();
        self.hay_trabajo(p.datos.punto.tipo);
        let tds = partes
            .iter()
            .enumerate()
            .map(|(i, x)| Td { d: ds[i], inicio: x.desde, largo: x.largo, cuenta: x.cuenta })
            .collect();
        Ok(TrabajoCola { tds, estado, largo: e.largo, entra: e.entra, despues })
    }

    pub fn examinar_cola(&mut self, p: &Punto, t: &TrabajoCola) -> Option<Resultado> {
        let primero = self.eds.leer(p.ed, ed::PRIMERO);
        recoger();
        // Lo que está antes de `HeadP` ya se retiró.
        let retirados = t.tds.iter().position(|x| self.tds.bus(x.d) == primero & !0xf).unwrap_or(t.tds.len());
        let (mut i, mut movidos) = (0, 0usize);
        while i < retirados {
            let x = &t.tds[i];
            let c = self.tds.leer(x.d, 0) >> 28;
            let actual = self.tds.leer(x.d, 1);
            let movido = if actual == 0 { x.largo } else { transferido(x.inicio, actual).min(x.largo) };
            if x.cuenta {
                movidos += movido as usize;
            }
            if c == codigo::FALTARON && t.entra && x.cuenta {
                // Corto antes del último TD: el ED quedó detenido y se salta lo
                // que falta de esta transferencia.
                let siguiente = t.estado.map_or(t.despues, |s| self.tds.bus(t.tds[s].d));
                if primero & ed::DETENIDO != 0 && retirados == i + 1 {
                    publicar();
                    self.eds.poner(p.ed, ed::PRIMERO, siguiente | primero & ed::TOGGLE);
                    publicar();
                    self.hay_trabajo(p.datos.punto.tipo);
                }
                match t.estado {
                    Some(s) => {
                        i = s;
                        continue;
                    }
                    None => return Some(Resultado::de(Fin::Corta, 0, movidos)),
                }
            }
            if c != codigo::BIEN {
                let fin = if c >= codigo::SIN_TOCAR { Fin::Otro } else { fin_de(c) };
                return Some(Resultado::de(fin, c, movidos));
            }
            i += 1;
        }
        if retirados < t.tds.len() {
            return None;
        }
        let fin = if t.entra && movidos < t.largo { Fin::Corta } else { Fin::Bien };
        Some(Resultado::de(fin, 0, movidos))
    }

    pub fn soltar_cola(&mut self, t: TrabajoCola) {
        for x in t.tds {
            self.tds.soltar(x.d);
        }
    }
}

/// Las características de un ED (4.2.1).
fn caracteristicas(d: &DatosPunto) -> u32 {
    let mut car = u32::from(d.aparato) | d.numero() << 7 | (d.paquete() as u32) << 16;
    if d.velocidad == Velocidad::Baja {
        car |= ed::LENTO;
    }
    if d.punto.tipo == TipoPunto::Isocrono {
        car |= ed::ISOCRONO;
    }
    // En control, el sentido lo dice cada TD.
    if d.punto.tipo != TipoPunto::Control {
        car |= if d.entra() { ed::ENTRA } else { ed::SALE };
    }
    car
}

/// Bytes entre el primero y donde quedó `CurrentBufferPointer`, que puede haber
/// pasado a la segunda página.
fn transferido(inicio: u32, actual: u32) -> u32 {
    if inicio & !0xfff == actual & !0xfff {
        actual.saturating_sub(inicio)
    } else {
        0x1000 - (inicio & 0xfff) + (actual & 0xfff)
    }
}
