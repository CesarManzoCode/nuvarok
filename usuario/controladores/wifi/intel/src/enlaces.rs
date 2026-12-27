//! Interfaces, canales y enlaces. En el firmware son tres cosas: el MAC (una
//! interfaz), el contexto de radio (un canal con su ancho) y el enlace, que junta
//! los dos y lleva tasas, colas de WMM, protección y color. Los de 7000 a 9000 no
//! tienen enlaces: `viejo` lo reparte entre su MAC y sus uniones.

use alloc::format;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::fallo::Causa;
use controlador::familias::wifi::{Ancho, Banda, Canal, Enlace, Evento, Interfaz, Modo, cambio, mhz_de};
use intel_wifi::{Arma, Familia, Paq, en8, en32};

use crate::chip::{AGREGAR, CAMBIAR, Chip, ENLACES, EnlacePuesto, Inter, NINGUNO, QUITAR, Radiado};

/// Qué cambia en un enlace (`modify_mask`).
pub mod parte {
    pub const ACTIVO: u32 = 1;
    pub const TASAS: u32 = 2;
    pub const PROTECCION: u32 = 4;
    pub const QOS: u32 = 8;
    pub const TIEMPOS: u32 = 0x10;
    pub const HE: u32 = 0x20;
    pub const COLOR: u32 = 0x40;
    pub const EHT: u32 = 0x80;
    pub const TODO: u32 = TASAS | PROTECCION | QOS | TIEMPOS | HE | COLOR | EHT;
}

/// Qué recibir (`filter_flags`).
mod filtra {
    pub const TODO: u32 = 1;
    pub const CONTROL: u32 = 2;
    pub const GRUPO: u32 = 4;
    pub const BALIZAS: u32 = 8;
    pub const SONDAS: u32 = 0x20;
}

/// Las tasas obligatorias que quedan por debajo de la básica más baja también van:
/// con ellas se contesta. Devuelve las de 802.11b y las OFDM.
pub fn basicas(red: u16) -> (u32, u32) {
    let (mut b, mut o) = (u32::from(red & 0xf), u32::from(red >> 4));
    let (primera_b, primera_o) = (b.trailing_zeros(), o.trailing_zeros());
    for n in [3, 2, 1, 0] {
        if n == 0 || primera_b > n {
            b |= 1 << n;
        }
    }
    // 24, 12 y 6 Mbit/s.
    for n in [4, 2, 0] {
        if n == 0 || primera_o > n {
            o |= 1 << n;
        }
    }
    (b, o)
}

pub fn ancho_fw(a: Ancho) -> u8 {
    match a {
        Ancho::M20SinHt | Ancho::M20 => 0,
        Ancho::M40 => 1,
        Ancho::M80 => 2,
        Ancho::M80Mas80 | Ancho::M160 => 3,
        Ancho::M320 => 4,
    }
}

pub fn banda_fw(b: Banda) -> u8 {
    match b {
        Banda::G5 => 0,
        Banda::G2 => 1,
        Banda::G6 => 2,
    }
}

/// Dónde está el primario dentro del ancho: cuántos canales de 20 lo separan del
/// centro y de qué lado.
pub fn lugar_del_primario(c: &Canal) -> u8 {
    if c.primario == c.centro {
        return 0;
    }
    let lejos = c.primario.abs_diff(c.centro).saturating_sub(10) / 20;
    let r = (lejos & 3 | (lejos & 4) << 1) as u8;
    if c.primario > c.centro { r | 4 } else { r }
}

/// Uno cabe en el otro: los sirve el mismo contexto.
fn compatibles(a: &Canal, b: &Canal) -> bool {
    let ((ab, aa), (bb, ba)) = (a.bordes(), b.bordes());
    a.primario == b.primario && (ab <= bb && aa >= ba || bb <= ab && ba >= aa)
}

impl Chip {
    // --- Interfaces ---------------------------------------------------------------

    pub fn hacer_interfaz(&mut self, i: &Interfaz) -> Result<(), Fallo> {
        if self.interfaces.iter().any(|v| v.i.id == i.id) {
            self.deshacer_interfaz(i.id)?;
        }
        let fw = (0..4u8)
            .find(|n| self.interfaces.iter().all(|v| v.fw != *n))
            .ok_or_else(|| Fallo::nuevo(Causa::Lleno, "el firmware no lleva más de cuatro interfaces"))?;
        if i.multienlace && self.caps.enlaces < 2 {
            return Err(Fallo::no_soportado("una conexión de varios enlaces en este chip"));
        }
        self.interfaces.push(Inter { i: *i, fw, enlaces: Vec::new(), ahorro: Default::default(), protegida: false });
        let n = self.interfaces.len() - 1;
        let hecho = self.mandar_mac(n, AGREGAR).and_then(|()| {
            if i.multienlace {
                return Ok(());
            }
            // Con uno solo, su dirección es la de la interfaz.
            let e = self.guardar_enlace(n, Enlace { mac: i.mac, ..Enlace::default() })?;
            self.dar_enlace(n, e)
        });
        if hecho.is_err() {
            self.interfaces.pop();
        }
        hecho
    }

    pub fn deshacer_interfaz(&mut self, id: u8) -> Result<(), Fallo> {
        let i = self.inter(id)?;
        let suyas: Vec<u16> = self.estaciones.iter().filter(|e| e.e.interfaz == id).map(|e| e.e.id).collect();
        for s in suyas {
            self.sacar_estacion(s)?;
        }
        for e in 0..self.interfaces[i].enlaces.len() {
            self.apagar_punto(i, e)?;
            self.desactivar(i, e)?;
            self.interfaces[i].enlaces[e].contexto = None;
            if self.interfaces[i].enlaces[e].puesto {
                self.mandar_enlace(i, e, QUITAR, 0)?;
            }
        }
        self.mandar_mac(i, QUITAR)?;
        if self.busca.as_ref().is_some_and(|b| b.interfaz == id) {
            self.busca = None;
        }
        self.interfaces.remove(i);
        Ok(())
    }

    /// `MAC_CONFIG`.
    pub fn mandar_mac(&mut self, i: usize, accion: u32) -> Result<(), Fallo> {
        if !self.nuevo() {
            return self.mandar_mac_viejo(i, accion);
        }
        let version = self.v(3, 0x08, 1);
        let x = &self.interfaces[i];
        let mut a = Arma::nueva();
        a.w(u32::from(x.fw)).w(accion);
        let clase = match x.i.modo {
            Modo::Estacion => 5,
            Modo::PuntoAcceso => 8,
            Modo::Monitor => 2,
        };
        a.w(clase).bytes(&x.i.mac).h(0);
        let monitor = x.i.modo == Modo::Monitor;
        let asociada = x.asociada() && accion != AGREGAR;
        let filtro = match x.i.modo {
            Modo::Estacion if asociada => filtra::GRUPO,
            Modo::Estacion => filtra::GRUPO | filtra::BALIZAS,
            // Las balizas de los vecinos hacen falta para proteger a los clientes viejos.
            Modo::PuntoAcceso if self.estaciones.iter().any(|e| e.e.interfaz == x.i.id) => filtra::SONDAS | filtra::BALIZAS,
            Modo::PuntoAcceso => filtra::SONDAS,
            Modo::Monitor => filtra::TODO | filtra::CONTROL | filtra::BALIZAS | filtra::SONDAS | filtra::GRUPO,
        };
        a.w(filtro);
        let he = monitor && self.nvm.ax || x.enlaces.iter().any(|e| !e.datos.operacion_he.is_empty());
        let eht = self.m.eht && (monitor || x.enlaces.iter().any(|e| !e.datos.operacion_eht.is_empty()));
        let punto = x.i.modo == Modo::PuntoAcceso;
        if version >= 3 {
            a.b(u8::from(he && !punto)).b(u8::from(he && punto)).b(u8::from(eht)).b(0).w(0);
        } else {
            a.h(u16::from(he && !punto)).h(u16::from(he && punto)).w(u32::from(eht && version == 2));
        }
        // No acusa dentro del mismo PPDU de HE.
        a.w(1);
        if x.i.modo == Modo::Estacion {
            let autorizada = self
                .punto_de(x.i.id)
                .is_some_and(|k| self.estaciones[k].estado == controlador::familias::wifi::EstadoEstacion::Autorizada);
            // Mientras se hacen las claves, el Bluetooth cede el aire.
            let prisa = asociada && !autorizada && (self.siete() || self.u.capa(61));
            let aid = x.enlaces.iter().map(|e| e.datos.aid).max().unwrap_or(0);
            a.b(u8::from(asociada)).b(0);
            // Lo que espera 802.11be si el punto no dice otra cosa.
            a.h(if x.i.multienlace { 0x10ac } else { 0 });
            a.h(aid).h(0).h(if prisa { 1 << 5 } else { 0 }).h(0).w(0);
        }
        a.hasta(if version >= 4 { 56 } else { 52 });
        self.orden(3, 0x08, &a).map(drop)
    }

    // --- Enlaces -----------------------------------------------------------------------

    /// Anota un enlace, todavía sin el firmware.
    fn guardar_enlace(&mut self, i: usize, datos: Enlace) -> Result<usize, Fallo> {
        let fw = if self.siete() {
            let ocupados: Vec<u8> = self.interfaces.iter().flat_map(|x| x.enlaces.iter().map(|e| e.fw)).collect();
            (0..ENLACES).find(|n| !ocupados.contains(n)).ok_or_else(|| Fallo::nuevo(Causa::Lleno, "el firmware no lleva más de cuatro enlaces"))?
        } else {
            // Varias órdenes y avisos llevan el número del MAC donde va el del enlace.
            self.interfaces[i].fw
        };
        self.interfaces[i].enlaces.push(EnlacePuesto {
            fw,
            contexto: None,
            puesto: false,
            activo: false,
            datos,
            grupo: None,
            difusion: None,
            monitor: None,
            baliza: None,
            tim: Vec::new(),
            integridad: None,
            claves: Vec::new(),
            llaves: Vec::new(),
            senal: 0,
        });
        Ok(self.interfaces[i].enlaces.len() - 1)
    }

    /// Le da el enlace al firmware.
    fn dar_enlace(&mut self, i: usize, e: usize) -> Result<(), Fallo> {
        if !self.interfaces[i].enlaces[e].puesto {
            self.mandar_enlace(i, e, AGREGAR, 0)?;
            self.interfaces[i].enlaces[e].puesto = true;
        }
        Ok(())
    }

    /// `LINK_CONFIG`.
    pub fn mandar_enlace(&mut self, i: usize, e: usize, accion: u32, cambios: u32) -> Result<(), Fallo> {
        if !self.nuevo() {
            return self.mandar_enlace_viejo(i, e, accion, cambios);
        }
        let version = self.v(3, 0x09, 1);
        let x = &self.interfaces[i];
        let l = &x.enlaces[e];
        let d = &l.datos;
        let mut a = Arma::nueva();
        let ninguno = if self.siete() { 0xff } else { NINGUNO };
        let radio = l.contexto.and_then(|c| self.radiado(c)).map_or(ninguno, |r| r as u32);
        let numero = if x.i.multienlace { d.id } else { 0 };
        a.w(accion).w(u32::from(l.fw)).w(u32::from(x.fw)).w(if accion == AGREGAR { ninguno } else { radio });
        a.bytes(&d.mac).h(0);
        if accion != CAMBIAR {
            a.hasta(LARGO_ENLACE).pon(NUMERO_ENLACE, &[numero]);
            return self.orden(3, 0x09, &a).map(drop);
        }
        let canal = self.canal_de(i, e);
        // Sin asociarse todavía no hay HE que aplicar.
        let he = !d.operacion_he.is_empty() && (x.i.modo != Modo::Estacion || d.asociado);
        let mut cambios = cambios;
        if !he {
            cambios &= !(parte::HE | parte::COLOR);
        }
        // Lo perforado va en el contexto de radio desde su versión 6.
        if !he || d.operacion_eht.is_empty() || self.v(1, 0x08, 1) >= 6 {
            cambios &= !parte::EHT;
        }
        let (cck, ofdm) = basicas(d.tasas_basicas);
        a.w(cambios).w(u32::from(l.activo)).w(0).w(cck).w(ofdm).w(u32::from(d.preambulo_corto)).w(u32::from(d.ranura_corta));
        a.w(proteccion(d, canal.as_ref()));
        a.w(u32::from(d.wmm) | if canal.is_some_and(|c| c.ancho != Ancho::M20SinHt) { 2 } else { 0 });
        // Los FIFO se corrieron en uno en BZ.
        let fifo = if self.m.mac.familia >= Familia::Bz { 0 } else { 1 };
        for (n, q) in d.edca.iter().enumerate() {
            a.h(q.cw_min).h(q.cw_max).b(q.aifsn).b(1 << (n + fifo)).h(q.txop.saturating_mul(32));
        }
        a.ceros(8);
        a.ceros(4).ceros(32);
        a.w(u32::from(d.intervalo)).w(u32::from(d.intervalo) * u32::from(d.dtim.max(1)));
        a.h(if cambios & parte::EHT != 0 { canal.map_or(0, |c| c.perforado) } else { 0 });
        a.h(if he && version < 9 { d.rts_he } else { 0 });
        let sin_color = he && d.color == 0;
        a.w(u32::from(sin_color)).w(if version < 6 && he { 1 } else { 0 });
        if he && d.bssid_total != 0 {
            a.bytes(&d.bssid_transmisor).h(0).b(d.bssid_indice);
        } else {
            a.ceros(9);
        }
        a.b(if he { d.color } else { 0 }).b(numero).b(0);
        a.hasta(LARGO_ENLACE);
        self.orden(3, 0x09, &a).map(drop)
    }

    /// Ya tiene canal: lo enciende.
    fn activar(&mut self, i: usize, e: usize) -> Result<(), Fallo> {
        if self.interfaces[i].enlaces[e].activo {
            return Ok(());
        }
        let punto = self.interfaces[i].i.modo == Modo::PuntoAcceso;
        if punto {
            self.mandar_mac(i, CAMBIAR)?;
            // Al punto se le dice antes de encenderlo y a la estación, después.
            self.limitar_6ghz(i, e)?;
        }
        self.mandar_enlace(i, e, CAMBIAR, parte::TASAS)?;
        self.interfaces[i].enlaces[e].activo = true;
        if let Err(f) = self.mandar_enlace(i, e, CAMBIAR, parte::ACTIVO) {
            self.interfaces[i].enlaces[e].activo = false;
            return Err(f);
        }
        if !punto {
            self.limitar_6ghz(i, e)?;
        }
        self.energia_mac(i)?;
        if self.interfaces[i].i.modo == Modo::Monitor {
            self.poner_monitor(i, e)?;
        }
        Ok(())
    }

    fn desactivar(&mut self, i: usize, e: usize) -> Result<(), Fallo> {
        if !self.interfaces[i].enlaces[e].activo {
            return Ok(());
        }
        self.quitar_proteccion(i, e)?;
        self.interfaces[i].enlaces[e].activo = false;
        self.mandar_enlace(i, e, CAMBIAR, parte::ACTIVO)?;
        if let Some(m) = self.interfaces[i].enlaces[e].monitor.take() {
            self.sacar_monitor(m)?;
        }
        self.energia_mac(i)
    }

    /// Cuántos enlaces de una interfaz están encendidos.
    pub fn activos(&self, i: usize) -> usize {
        self.interfaces[i].enlaces.iter().filter(|e| e.activo).count()
    }

    /// Enciende un enlace con canal, si a su interfaz le toca: una estación empieza
    /// siempre con uno solo.
    fn activar_si_toca(&mut self, i: usize, e: usize) -> Result<(), Fallo> {
        let l = &self.interfaces[i].enlaces[e];
        if !l.puesto || l.contexto.is_none() || l.activo || self.interfaces[i].i.modo == Modo::Estacion && self.activos(i) != 0 {
            return Ok(());
        }
        self.activar(i, e)
    }

    // --- Canales ----------------------------------------------------------------------

    pub fn hacer_contexto(&mut self, id: u8, canal: &Canal) -> Result<(), Fallo> {
        if canal.ancho == Ancho::M80Mas80 {
            return Err(Fallo::no_soportado("un canal de 80+80 MHz"));
        }
        if canal.ancho.mhz() > self.m.ancho_max {
            return Err(Fallo::nuevo(Causa::Argumento, format!("este chip no pasa de {} MHz", self.m.ancho_max)));
        }
        if mhz_de(canal.banda, canal.numero()).is_none() {
            return Err(Fallo::nuevo(Causa::Argumento, format!("no hay canal en {} MHz", canal.primario)));
        }
        let Some(r) = self.radiado(id) else { return self.tomar_contexto(id, canal) };
        if self.contextos[r].usan.len() == 1 {
            self.contextos[r].usan[0].1 = *canal;
            return self.aplicar_contexto(r);
        }
        // Lo compartía: si sigue cabiendo, cambia para todos; si no, se aparta.
        let sigue = self.contextos[r].usan.iter().filter(|u| u.0 != id).all(|u| compatibles(&u.1, canal));
        if sigue {
            if let Some(u) = self.contextos[r].usan.iter_mut().find(|u| u.0 == id) {
                u.1 = *canal;
            }
            return self.aplicar_contexto(r);
        }
        let suyos: Vec<(usize, usize)> = self.enlaces_de(id);
        let encendidos: Vec<(usize, usize)> = suyos.iter().copied().filter(|(i, e)| self.interfaces[*i].enlaces[*e].activo).collect();
        for (i, e) in &encendidos {
            self.desactivar(*i, *e)?;
        }
        self.contextos[r].usan.retain(|u| u.0 != id);
        self.aplicar_contexto(r)?;
        self.tomar_contexto(id, canal)?;
        for (i, e) in encendidos {
            self.activar(i, e)?;
        }
        Ok(())
    }

    fn enlaces_de(&self, contexto: u8) -> Vec<(usize, usize)> {
        let de = |(i, x): (usize, &Inter)| x.enlaces.iter().enumerate().filter(|(_, l)| l.contexto == Some(contexto)).map(|(e, _)| (i, e)).collect::<Vec<_>>();
        self.interfaces.iter().enumerate().flat_map(de).collect()
    }

    /// Un contexto nuevo: en uno que ya lo contenga o en uno libre.
    fn tomar_contexto(&mut self, id: u8, canal: &Canal) -> Result<(), Fallo> {
        let r = self
            .contextos
            .iter()
            .position(|r| !r.usan.is_empty() && r.usan.iter().all(|u| compatibles(&u.1, canal)))
            .or_else(|| self.contextos.iter().position(|r| r.usan.is_empty()))
            .ok_or_else(|| Fallo::nuevo(Causa::Lleno, "el firmware no lleva más de tres canales"))?;
        self.contextos[r].usan.push((id, *canal));
        let hecho = self.aplicar_contexto(r);
        if hecho.is_err() {
            self.contextos[r].usan.retain(|u| u.0 != id);
        }
        hecho
    }

    /// Deja el contexto del firmware como lo piden los que lo usan.
    fn aplicar_contexto(&mut self, r: usize) -> Result<(), Fallo> {
        let (pide, tiene) = (self.contextos[r].pedido(), self.contextos[r].puesto);
        if pide == tiene {
            return Ok(());
        }
        let Some(canal) = pide else {
            if let Some(vieja) = tiene {
                self.mandar_contexto(r, &vieja, QUITAR)?;
            }
            self.contextos[r] = Radiado::default();
            return Ok(());
        };
        let Some(vieja) = tiene else {
            self.mandar_contexto(r, &canal, AGREGAR)?;
            self.contextos[r].puesto = Some(canal);
            return Ok(());
        };
        if vieja.primario == canal.primario {
            // Solo cambia el ancho: nadie se entera.
            self.mandar_contexto(r, &canal, CAMBIAR)?;
            self.contextos[r].puesto = Some(canal);
            return self.actualizar_anchos(r);
        }
        // Otro canal: los enlaces se sueltan mientras cambia.
        let ids: Vec<u8> = self.contextos[r].usan.iter().map(|u| u.0).collect();
        let mut encendidos = Vec::new();
        for (i, e) in ids.iter().flat_map(|c| self.enlaces_de(*c)).collect::<Vec<_>>() {
            if self.interfaces[i].enlaces[e].activo {
                self.desactivar(i, e)?;
                encendidos.push((i, e));
            }
        }
        self.mandar_contexto(r, &vieja, QUITAR)?;
        self.contextos[r].puesto = None;
        self.mandar_contexto(r, &canal, AGREGAR)?;
        self.contextos[r].puesto = Some(canal);
        for (i, e) in encendidos {
            self.activar(i, e)?;
        }
        self.actualizar_anchos(r)
    }

    /// `PHY_CONTEXT`, y cuántas antenas escuchan en él.
    fn mandar_contexto(&mut self, r: usize, c: &Canal, accion: u32) -> Result<(), Fallo> {
        if !self.nuevo() {
            return self.mandar_contexto_viejo(r, c, accion);
        }
        let version = self.v(1, 0x08, 3);
        let lugar = lugar_del_primario(c);
        let ancho = ancho_fw(c.ancho);
        let mut a = Arma::nueva();
        a.w(r as u32).w(accion);
        a.w(u32::from(c.numero())).b(banda_fw(c.banda)).b(ancho).b(lugar).b(0);
        // Los de dos bandas a la vez tienen un procesador para cada una.
        a.w(u32::from(self.u.capa(40) && c.banda != Banda::G2));
        let aparte = self.v(5, 0x08, 0) >= 2;
        if version >= 5 {
            a.b(ancho).b(lugar).h(c.perforado);
        } else {
            a.w(if aparte { 0 } else { self.cadenas() });
        }
        a.w(0).b(lugar ^ 4).ceros(3);
        self.orden(0, 0x08, &a)?;
        if accion != QUITAR && self.v(5, 0x08, 0) == 2 {
            self.orden(5, 0x08, Arma::nueva().w(r as u32).w(self.cadenas()).hasta(32))?;
        }
        Ok(())
    }

    /// Con cuántas antenas escuchar, en reposo y recibiendo.
    pub fn cadenas(&self) -> u32 {
        let n = self.antenas_rx.count_ones().clamp(1, 3);
        u32::from(self.antenas_rx) << 1 | n << 10 | n << 12
    }

    pub fn deshacer_contexto(&mut self, id: u8) -> Result<(), Fallo> {
        let Some(r) = self.radiado(id) else { return Ok(()) };
        for (i, e) in self.enlaces_de(id) {
            self.desactivar(i, e)?;
            self.interfaces[i].enlaces[e].contexto = None;
        }
        self.contextos[r].usan.retain(|u| u.0 != id);
        self.aplicar_contexto(r)
    }

    pub fn ligar(&mut self, interfaz: u8, enlace: u8, contexto: Option<u8>) -> Result<(), Fallo> {
        let i = self.inter(interfaz)?;
        let donde = self.interfaces[i].enlaces.iter().position(|e| e.datos.id == enlace);
        let Some(c) = contexto else {
            let Some(e) = donde else { return Ok(()) };
            self.desactivar(i, e)?;
            self.interfaces[i].enlaces[e].contexto = None;
            // Una estación que nunca llegó a unirse deja restos en el firmware.
            let x = &self.interfaces[i];
            if self.siete() && x.i.modo == Modo::Estacion && !x.i.multienlace && self.punto_de(interfaz).is_none() {
                self.mandar_enlace(i, e, QUITAR, 0)?;
                self.interfaces[i].enlaces[e].puesto = false;
                self.dar_enlace(i, e)?;
            }
            return Ok(());
        };
        if self.radiado(c).is_none() {
            return Err(Fallo::nuevo(Causa::Argumento, format!("no hay contexto {}", c)));
        }
        let e = match donde {
            Some(e) => e,
            None if self.interfaces[i].i.multienlace => self.guardar_enlace(i, Enlace { id: enlace, ..Enlace::default() })?,
            None => return Err(Fallo::nuevo(Causa::Argumento, format!("la interfaz {} tiene un solo enlace, el 0", interfaz))),
        };
        if self.interfaces[i].enlaces[e].contexto == Some(c) {
            return self.activar_si_toca(i, e);
        }
        self.desactivar(i, e)?;
        self.interfaces[i].enlaces[e].contexto = Some(c);
        self.activar_si_toca(i, e)
    }

    // --- Lo que cambia mientras se usa ------------------------------------------------

    pub fn ajustar_enlace(&mut self, interfaz: u8, d: &Enlace, cambios: u32) -> Result<(), Fallo> {
        let i = self.inter(interfaz)?;
        let e = match self.interfaces[i].enlaces.iter().position(|e| e.datos.id == d.id) {
            Some(e) => e,
            None if self.interfaces[i].i.multienlace => self.guardar_enlace(i, d.clone())?,
            None => return Err(Fallo::nuevo(Causa::Argumento, format!("la interfaz {} tiene un solo enlace, el 0", interfaz))),
        };
        let antes = self.interfaces[i].asociada();
        let estacion = self.interfaces[i].i.modo == Modo::Estacion;
        self.interfaces[i].enlaces[e].datos = d.clone();
        self.dar_enlace(i, e)?;
        self.activar_si_toca(i, e)?;
        let ahora = self.interfaces[i].asociada();
        if estacion && (antes != ahora || cambios & cambio::ASOCIADO != 0 && ahora) {
            self.mandar_mac(i, CAMBIAR)?;
        }
        if !self.interfaces[i].enlaces[e].activo {
            return Ok(());
        }
        let punto = self.interfaces[i].enlaces[e].baliza.is_some();
        let mut toca = 0;
        if estacion && cambios & (cambio::TASAS | cambio::ERP | cambio::BSSID) != 0 {
            toca |= parte::TASAS;
        }
        if ahora || punto {
            let pares = [
                (cambio::TASAS | cambio::ERP, parte::TASAS),
                (cambio::ERP | cambio::HT, parte::PROTECCION),
                (cambio::EDCA, parte::QOS),
                (cambio::BALIZA, parte::TIEMPOS),
                (cambio::HE | cambio::ASOCIADO, parte::HE | parte::COLOR),
                (cambio::EHT | cambio::ASOCIADO, parte::EHT),
            ];
            toca |= pares.iter().filter(|p| cambios & p.0 != 0).fold(0, |m, p| m | p.1);
        }
        if toca != 0 {
            self.mandar_enlace(i, e, CAMBIAR, toca)?;
        }
        if cambios & cambio::POTENCIA != 0 {
            self.poner_potencia(i, e, d.potencia)?;
        }
        if cambios & cambio::HE != 0 {
            self.limitar_6ghz(i, e)?;
        }
        if estacion && (antes != ahora || cambios & (cambio::BALIZA | cambio::ASOCIADO) != 0) {
            self.energia_mac(i)?;
            if !self.u.api(68) {
                let flujos = self.punto_de(interfaz).filter(|_| ahora).map(|k| {
                    let p = &self.estaciones[k].e.enlaces;
                    p.iter().filter(|l| l.ht.is_some() || l.he.is_some()).map(|l| l.flujos).max().unwrap_or(0)
                });
                self.fijar_fifo(flujos)?;
            }
        }
        Ok(())
    }

    /// Deja encendidos los enlaces de una conexión de varios: hasta dos, y el
    /// segundo solo si el firmware puede con los dos.
    pub fn elegir_enlaces(&mut self, interfaz: u8, cuales: u16) -> Result<(), Fallo> {
        let i = self.inter(interfaz)?;
        if !self.interfaces[i].i.multienlace {
            return Ok(());
        }
        let quiere = |c: &Chip, e: usize| cuales & 1u16.checked_shl(u32::from(c.interfaces[i].enlaces[e].datos.id)).unwrap_or(0) != 0;
        let tope = usize::from(self.caps.enlaces.max(1));
        let n = self.interfaces[i].enlaces.len();
        // Primero los que ya están, para no soltar la conexión.
        let mut quedan: Vec<usize> = (0..n).filter(|e| self.interfaces[i].enlaces[*e].activo && quiere(self, *e)).collect();
        for e in 0..n {
            let l = &self.interfaces[i].enlaces[e];
            let otra_banda = |c: &Chip, q: &usize| c.canal_de(i, *q).map(|x| x.primario) != c.canal_de(i, e).map(|x| x.primario);
            if quedan.len() < tope && !quedan.contains(&e) && quiere(self, e) && l.contexto.is_some() && quedan.iter().all(|q| otra_banda(self, q)) {
                quedan.push(e);
            }
        }
        quedan.truncate(tope);
        if quedan.is_empty() {
            return Err(Fallo::nuevo(Causa::Argumento, format!("ninguno de los enlaces {:#x} tiene canal", cuales)));
        }
        // El firmware pide la estación puesta en el enlace antes de encenderlo, y no
        // quiere más de dos encendidos ni un momento.
        let mut todos: Vec<usize> = (0..n).filter(|e| self.interfaces[i].enlaces[*e].activo).collect();
        todos.extend(quedan.iter().copied().filter(|e| !self.interfaces[i].enlaces[*e].activo));
        self.repartir_estaciones(i, &todos)?;
        self.repartir_estaciones(i, &quedan)?;
        for e in 0..n {
            if !quedan.contains(&e) {
                self.quitar_claves_grupo(i, e)?;
                self.desactivar(i, e)?;
            }
        }
        for e in quedan {
            self.activar(i, e)?;
            self.poner_claves_grupo(i, e)?;
        }
        self.mandar_mac(i, CAMBIAR)
    }

    /// El firmware dejó de poder con dos enlaces: sigue con uno.
    pub fn volver_a_uno(&mut self, i: usize, porque: &str) {
        if self.activos(i) < 2 {
            return;
        }
        // El de mejor señal.
        let mejor = self.interfaces[i].enlaces.iter().filter(|e| e.activo).max_by_key(|e| if e.senal == 0 { i8::MIN } else { e.senal }).map(|e| e.datos.id);
        let (id, Some(mejor)) = (self.interfaces[i].i.id, mejor) else { return };
        self.diario.anotar(format!("sigue solo con el enlace {}: {}", mejor, porque));
        if let Err(f) = self.elegir_enlaces(id, 1u16.checked_shl(u32::from(mejor)).unwrap_or(1)) {
            self.diario.avisar(format!("volver a un enlace: {}", f));
        }
    }

    // --- Tiempo de canal ---------------------------------------------------------------

    /// `SESSION_PROTECTION`: no deja el canal mientras se conecta.
    pub fn reservar(&mut self, interfaz: u8, enlace: u8, mhz: Option<u16>, ms: u16) -> Result<(), Fallo> {
        let (i, e) = self.donde(interfaz, enlace)?;
        let canal = self.canal_de(i, e).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "ese enlace no tiene canal"))?;
        if mhz.is_some_and(|m| m != canal.primario) {
            return Err(Fallo::no_soportado("quedarse en un canal que no es el del enlace"));
        }
        if self.interfaces[i].i.modo != Modo::Estacion {
            return Err(Fallo::no_soportado("reservar el canal si no es para conectarse"));
        }
        if !self.interfaces[i].enlaces[e].activo {
            if self.interfaces[i].i.multienlace {
                // Había quedado encendido otro: se empieza por el que dice el servicio.
                self.elegir_enlaces(interfaz, 1u16.checked_shl(u32::from(enlace)).unwrap_or(0))?;
            } else {
                self.activar(i, e)?;
            }
        }
        let tu = (u32::from(ms) * 1000).div_ceil(1024);
        if self.nuevo() || self.u.capa(54) {
            let fw = self.interfaces[i].enlaces[e].fw;
            self.orden(3, 0x05, Arma::nueva().w(u32::from(fw)).w(AGREGAR).w(0).w(tu).w(0).w(0))?;
        } else {
            self.reservar_viejo(i, tu)?;
        }
        self.interfaces[i].protegida = true;
        Ok(())
    }

    fn quitar_proteccion(&mut self, i: usize, e: usize) -> Result<(), Fallo> {
        if !core::mem::take(&mut self.interfaces[i].protegida) {
            return Ok(());
        }
        if self.nuevo() || self.u.capa(54) {
            let fw = self.interfaces[i].enlaces[e].fw;
            self.orden(3, 0x05, Arma::nueva().w(u32::from(fw)).w(QUITAR).w(0).w(0).w(0).w(0))?;
        } else {
            self.soltar_reserva_vieja(i)?;
        }
        Ok(())
    }

    pub fn aviso_reserva(&mut self, p: &Paq) {
        let Some((i, _)) = self.de_enlace(en8(&p.datos, 0)) else { return };
        let (bien, empieza) = (en32(&p.datos, 4) != 0, en32(&p.datos, 8) != 0);
        let interfaz = self.interfaces[i].i.id;
        self.reserva_cambio(i, interfaz, bien && empieza);
    }

    pub fn reserva_cambio(&mut self, i: usize, interfaz: u8, empieza: bool) {
        self.interfaces[i].protegida = empieza;
        self.evento(if empieza { Evento::Protegido { interfaz } } else { Evento::FinProteccion { interfaz } });
    }

    // --- Cambio de canal anunciado -------------------------------------------------------

    /// Como punto, la cuenta va en la baliza y el firmware la lleva. Como estación,
    /// los firmware que no leen el anuncio solos necesitan que se les diga.
    pub fn anunciar_cambio(&mut self, interfaz: u8, enlace: u8, cuenta: u8, callar: bool) -> Result<(), Fallo> {
        let (i, e) = self.donde(interfaz, enlace)?;
        if self.interfaces[i].i.modo != Modo::Estacion || self.u.version_aviso(3, 0xf9, 0) != 0 || !self.u.capa(46) {
            return Ok(());
        }
        let tsf = self.interfaces[i].enlaces[e].datos.tsf_baliza as u32;
        let mac = self.interfaces[i].fw;
        self.orden(3, 0x04, Arma::nueva().w(u32::from(mac)).w(AGREGAR).w(tsf).b(cuenta).b(0).b(u8::from(callar)).b(0)).map(drop)
    }

    pub fn aviso_cambio(&mut self, p: &Paq) {
        let Some((i, e)) = self.de_enlace(en8(&p.datos, 0)) else { return };
        let (interfaz, enlace) = (self.interfaces[i].i.id, self.interfaces[i].enlaces[e].datos.id);
        self.evento(Evento::CuentaCumplida { interfaz, enlace });
    }

    // --- Potencia ---------------------------------------------------------------------------

    /// El límite de un enlace, en dBm.
    pub fn poner_potencia(&mut self, i: usize, e: usize, dbm: i8) -> Result<(), Fallo> {
        let version = self.v(0, 0x9f, 3);
        let x = &self.interfaces[i];
        let l = &x.enlaces[e];
        if !l.puesto {
            return Ok(());
        }
        // En octavos de dBm; de lo más que da en adelante, sin límite.
        let octavos = if dbm >= crate::region::POTENCIA { 0x7fff } else { (i16::from(dbm.max(0)) * 8) as u16 };
        let (quien, largo) = match version {
            11.. => (l.fw, 10 + 96 + 2 + 8),
            10 => (l.fw, 10 + 88 + 2 + 8),
            9 => (l.fw, 10 + 2 + 20 + 4 + 4),
            8 => (x.fw, 16 + 88 + 4 + 12),
            _ if self.u.api(45) => (x.fw, 16 + 20 + 8),
            _ if self.u.capa(84) => (x.fw, 16 + 20 + 4),
            _ => (x.fw, 16 + 20),
        };
        self.orden(0, 0x9f, Arma::nueva().w(0).w(u32::from(quien)).h(octavos).hasta(largo)).map(drop)
    }

    /// En 6 GHz el límite depende de qué clase de punto sea.
    fn limitar_6ghz(&mut self, i: usize, e: usize) -> Result<(), Fallo> {
        if !self.nuevo() || self.v(4, 0x0c, 0) == 0 || self.canal_de(i, e).is_none_or(|c| c.banda != Banda::G6) {
            return Ok(());
        }
        let l = &self.interfaces[i].enlaces[e];
        let clase = match self.interfaces[i].i.modo {
            // De potencia muy baja, que vale en todos lados.
            Modo::PuntoAcceso => 2,
            Modo::Estacion => match clase_6ghz(&l.datos.operacion_he) {
                Some(0 | 3) => 0,
                Some(1 | 4) => 1,
                Some(2) => 2,
                _ => return Ok(()),
            },
            Modo::Monitor => return Ok(()),
        };
        let mut a = Arma::nueva();
        a.h(u16::from(l.fw)).h(clase).bytes(&[0x7f; 21]).ceros(3);
        self.orden(4, 0x0c, &a).map(drop)
    }
}

/// Bytes de `LINK_CONFIG`, igual en todas sus versiones, y dónde va el número que
/// el enlace tiene en el aire.
const LARGO_ENLACE: usize = 208;
const NUMERO_ENLACE: usize = 166;

/// Qué proteger con RTS o CTS por haber estaciones que no entienden lo nuevo.
pub fn proteccion(d: &Enlace, canal: Option<&Canal>) -> u32 {
    let mut p = u32::from(d.proteger_erp);
    let ancho = canal.is_some_and(|c| c.ancho.mhz() > 20);
    if matches!(d.modo_ht & 3, 1 | 3) || d.modo_ht & 3 == 2 && ancho {
        p |= 2 | 4;
    }
    p
}

/// La clase de punto de 6 GHz que dice su `HE Operation`.
fn clase_6ghz(he: &[u8]) -> Option<u8> {
    let p = u32::from_le_bytes([*he.first()?, *he.get(1)?, *he.get(2)?, 0]);
    if p & 1 << 17 == 0 {
        return None;
    }
    let en = 6 + if p & 1 << 14 != 0 { 3 } else { 0 } + if p & 1 << 15 != 0 { 1 } else { 0 };
    he.get(en + 1).map(|c| c >> 3 & 7)
}
