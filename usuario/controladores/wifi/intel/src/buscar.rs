//! Buscar redes: la recorre el firmware solo, con la sonda que se le arma. Cada
//! generación tiene su orden; lo que se pide y lo que se avisa es igual.

use alloc::format;
use alloc::vec::Vec;

use biblioteca::tiempo::monotonico;
use controlador::Fallo;
use controlador::fallo::Causa;
use controlador::familias::wifi::{Banda, Buscar, Evento, Modo, Ocupacion, TASAS_LEGADAS, Tasa, mhz_de, numero_de};
use intel_wifi::tasas::al_chip;
use intel_wifi::{Arma, Familia, Paq, en8, en32};

use crate::chip::{Busca, Chip};
use crate::enlaces::banda_fw;

const PRIORIDAD: u32 = 6;
const NOMBRES: usize = 20;
/// Lo que mide la parte de la sonda en la orden.
const SONDA: usize = 512;
const CORTOS: usize = 8;
const DIRECCIONES: usize = 16;

/// En qué canales gasta menos porque ya vio que no hay nada (EBS).
mod canal {
    pub const EBS: u8 = 1 | 2 | 4;
    pub const EBS_A_TROZOS: u8 = 8;
    pub const ORDENAR: u8 = 0x20;
    pub const PREFERIDOS_SIN_FILTRO: u8 = 0x40;
}

/// El SSID corto con que se anuncian los vecinos de 6 GHz: el CRC-32 del nombre.
pub fn ssid_corto(nombre: &[u8]) -> u32 {
    !nombre.iter().fold(!0u32, |c, b| (0..8).fold(c ^ u32::from(*b), |c, _| if c & 1 != 0 { c >> 1 ^ 0xedb8_8320 } else { c >> 1 }))
}

/// Uno de los canales de 6 GHz donde los puntos se dejan encontrar.
fn preferido(numero: u8) -> bool {
    numero % 16 == 5
}

/// La sonda partida como la quiere el firmware: la cabecera con el nombre vacío,
/// lo de cada banda y lo común.
struct Sonda {
    trozos: [(u16, u16); 5],
    cuerpo: Vec<u8>,
}

impl Sonda {
    fn poner(&self, a: &mut Arma, seis: bool) {
        for (n, (en, largo)) in self.trozos.iter().enumerate() {
            if n != 3 || seis {
                a.h(*en).h(*largo);
            }
        }
        a.campo(&self.cuerpo, SONDA);
    }
}

/// Cuánto se sale del canal propio y cuánto vuelve a él, en unidades de 1024 µs.
struct Turnos {
    fuera: u32,
    dentro: u32,
}

impl Chip {
    /// Lo que vale para todas las búsquedas.
    pub fn preparar_busqueda(&mut self) -> Result<(), Fallo> {
        if !self.siete() && !self.u.capa(2) {
            return Ok(());
        }
        let (tx, rx) = (u32::from(self.antenas_tx), u32::from(self.antenas_rx));
        let mut a = Arma::nueva();
        if self.siete() || self.u.api(56) {
            let difusion = match self.viejo.auxiliar {
                Some(s) => s,
                None if self.v(1, 0x0c, 0) < 5 => 0xff,
                None => 0,
            };
            a.b(0).b(0).b(difusion).b(0).w(tx).w(rx);
        } else {
            let canales: Vec<u8> = self
                .caps
                .bandas
                .iter()
                .filter(|b| b.banda != Banda::G6)
                .flat_map(|b| &b.canales)
                .filter_map(|c| numero_de(c.mhz))
                .take((self.u.canales_busqueda as usize).min(63))
                .collect();
            // Activar, dejar que pida el concentrador, y que valga cada campo.
            let marcas = 1 | 8 | 0x100 | 0x200 | 0x400 | 0x800 | 0x2000 | 0x4000 | 0x8000 | 1 << 17 | (canales.len() as u32) << 26;
            a.w(marcas).w(tx).w(rx).w(0x0fff_0fff);
            if self.m.mac.familia >= Familia::S22000 {
                a.ceros(16);
            } else {
                a.ceros(8);
            }
            a.b(10).b(110).b(44).b(90).bytes(&self.nvm.mac).b(self.viejo.auxiliar.unwrap_or(0xff)).b(0xf);
            a.campo(&canales, self.u.canales_busqueda as usize);
        }
        self.orden(1, 0x0c, &a)?;
        Ok(())
    }

    /// Empieza una búsqueda. Los canales de 6 GHz van en una segunda vuelta, que se
    /// pregunta de otra manera.
    pub fn empezar_busqueda(&mut self, que: &Buscar) -> Result<(), Fallo> {
        if self.busca.is_some() {
            return Err(Fallo::nuevo(Causa::Lleno, "ya hay una búsqueda en marcha"));
        }
        let (altos, bajos): (Vec<_>, Vec<_>) = que.canales.iter().copied().partition(|c| Banda::de_mhz(c.0) == Some(Banda::G6));
        let con = |canales: Vec<(u16, bool)>| Buscar { canales, ..que.clone() };
        let (ahora, luego) = match (bajos.is_empty(), altos.is_empty()) {
            (true, true) => return Err(Fallo::nuevo(Causa::Argumento, "buscar sin ningún canal")),
            (false, false) => (con(bajos), Some(con(altos))),
            (true, false) => (con(altos), None),
            (false, true) => (con(bajos), None),
        };
        self.ocupacion.clear();
        self.recorrer(&ahora)?;
        self.busca = Some(Busca { interfaz: que.interfaz, cancelada: false, resto: luego, desde: monotonico() });
        Ok(())
    }

    fn recorrer(&mut self, que: &Buscar) -> Result<(), Fallo> {
        let i = self.inter(que.interfaz)?;
        self.alternar();
        if !self.siete() && !self.u.capa(2) {
            let a = self.busqueda_lmac(i, que)?;
            return self.orden(0, 0x51, &a).map(drop);
        }
        let version = self.v(1, 0x0d, if self.siete() { 18 } else { 0 });
        let a = match version {
            14..=18 => self.busqueda_nueva(i, que, version)?,
            // Las primeras se distinguen por lo que el firmware dice saber.
            0..=9 if !self.nuevo() => self.busqueda_vieja(i, que)?,
            v => return Err(Fallo::no_soportado(&format!("la búsqueda versión {} de este firmware", v))),
        };
        self.orden(1, 0x0d, &a).map(drop)
    }

    /// Pregunta por nombre, si es uno solo y tiene.
    fn una_sola(que: &Buscar) -> bool {
        matches!(que.nombres.as_slice(), [n] if !n.is_empty())
    }

    fn turnos(&self, que: &Buscar) -> Turnos {
        if !self.interfaces.iter().any(|i| i.asociada() || i.i.modo == Modo::PuntoAcceso) {
            Turnos { fuera: 0, dentro: 0 }
        } else {
            Turnos { fuera: 120, dentro: if que.suave { 120 } else { 30 } }
        }
    }

    fn con_ebs(&self) -> bool {
        self.u.banderas & 1 << 25 != 0 && !self.sin_ebs
    }

    /// Agrega el canal en que salió y la potencia: lo pide la medida de radio.
    fn dice_canal(&self) -> bool {
        self.siete() || self.u.capa(9)
    }

    fn sonda(&self, que: &Buscar) -> Sonda {
        for con_extra in [true, false] {
            let mut c = Vec::from([0x40, 0, 0, 0]);
            c.extend_from_slice(&[0xff; 6]);
            c.extend_from_slice(&que.mac);
            c.extend_from_slice(&que.bssid);
            c.extend_from_slice(&[0; 4]);
            let mut trozos = [(0, c.len() as u16), (0, 0), (0, 0), (0, 0), (0, 0)];
            for (n, banda) in Banda::TODAS.into_iter().enumerate() {
                let desde = c.len();
                let Some(b) = self.caps.bandas.iter().find(|b| b.banda == banda) else {
                    trozos[1 + n] = (desde as u16, 0);
                    continue;
                };
                let tasas: Vec<u8> = TASAS_LEGADAS.iter().enumerate().filter(|(t, _)| b.tasas & 1 << t != 0).map(|(_, x)| (x / 5) as u8).collect();
                let (unas, otras) = tasas.split_at(tasas.len().min(8));
                c.extend_from_slice(&[1, unas.len() as u8]);
                c.extend_from_slice(unas);
                if !otras.is_empty() {
                    c.extend_from_slice(&[50, otras.len() as u8]);
                    c.extend_from_slice(otras);
                }
                if banda == Banda::G2 && self.dice_canal() {
                    // El número lo pone el firmware en cada canal.
                    c.extend_from_slice(&[3, 1, 0]);
                }
                if con_extra {
                    c.extend_from_slice(&que.extra[n]);
                }
                trozos[1 + n] = (desde as u16, (c.len() - desde) as u16);
            }
            let desde = c.len();
            if self.siete() || self.dice_canal() && !self.u.capa(10) {
                c.extend_from_slice(&[0xdd, 7, 0x00, 0x50, 0xf2, 8, 0, 0, 0]);
            }
            trozos[4] = (desde as u16, (c.len() - desde) as u16);
            if c.len() <= SONDA {
                return Sonda { trozos, cuerpo: c };
            }
        }
        Sonda { trozos: [(0, 0); 5], cuerpo: Vec::new() }
    }

    /// Los nombres por los que se pregunta, y un bit por cada uno. El firmware
    /// empieza por el último, así que van al revés.
    fn nombres(a: &mut Arma, que: &Buscar) -> u32 {
        let n = que.nombres.len().min(NOMBRES);
        for s in que.nombres[..n].iter().rev() {
            a.b(0).b(s.len().min(32) as u8).campo(s, 32);
        }
        a.ceros((NOMBRES - n) * 34);
        (1u32 << n) - 1
    }

    /// De la versión 14 a la 18.
    fn busqueda_nueva(&mut self, i: usize, que: &Buscar, version: u8) -> Result<Arma, Fallo> {
        let seis = que.canales.iter().any(|c| Banda::de_mhz(c.0) == Some(Banda::G6));
        let calla = que.nombres.is_empty();
        let lugares = if version >= 18 { 68 } else { 67 };
        if que.canales.len() > lugares {
            return Err(Fallo::nuevo(Causa::Argumento, format!("{} canales en una búsqueda: caben {}", que.canales.len(), lugares)));
        }
        let mut marcas = 0x2u16 | 0x80;
        if calla {
            marcas |= 0x800;
        } else if Self::una_sola(que) {
            marcas |= 0x40;
        }
        let mut otras = 0;
        if version >= 15 {
            if seis && (self.siete() || self.u.capa(111)) {
                otras |= 4;
            }
            if calla && (self.siete() || self.u.version_aviso(6, 0xfb, 0) >= 1) {
                // De paso, cuánto se ocupa cada canal.
                otras |= 8;
            }
        }
        let desde = if version < 16 { self.interfaces[i].fw } else { self.interfaces[i].enlaces.first().map_or(0, |e| e.fw) };
        let t = self.turnos(que);
        let mut a = Arma::nueva();
        a.w(0).w(PRIORIDAD);
        a.h(marcas).b(0).b(desde).b(10).b(10).b(2).b(8).b(10).b(otras);
        a.h(if que.nombres.first().is_some_and(|n| !n.is_empty()) { 100 } else { 300 });
        a.w(t.fuera).w(0).w(t.dentro).w(0).w(PRIORIDAD);
        let pasiva = que.pasiva_ms.clamp(20, 110) as u8;
        a.b(pasiva).b(pasiva).b(0).b(0);

        let nombres = (1u32 << que.nombres.len().min(NOMBRES)) - 1;
        let mut sufijo = Arma::nueva();
        self.sonda(que).poner(&mut sufijo, true);
        let (mut cortos, mut direcciones) = (Vec::new(), Vec::new());
        let mut lista = Arma::nueva();
        let mut cuantos = 0u8;
        if !seis {
            sufijo.ceros(4);
            Self::nombres(&mut sufijo, que);
            for (mhz, activa) in &que.canales {
                let (Some(banda), Some(numero)) = (Banda::de_mhz(*mhz), numero_de(*mhz)) else { continue };
                // Sin nombres marcados no pregunta en él.
                let m = if *activa { nombres } else { 0 };
                let b = banda_fw(banda);
                if version >= 17 {
                    lista.w(m | u32::from(b) << 30).b(numero).b(0);
                } else {
                    lista.w(m).b(numero).b(b);
                }
                lista.b(1).b(0);
                cuantos += 1;
            }
        } else {
            let ocultas: Vec<&Vec<u8>> = que.nombres.iter().filter(|n| !n.is_empty()).take(CORTOS).collect();
            cortos = ocultas.iter().map(|n| ssid_corto(n)).collect();
            for (_, bssid, corto) in que.vecinos_6ghz.iter().filter(|v| que.canales.iter().any(|c| c.0 == v.0)) {
                if let Some(c) = corto
                    && !cortos.contains(c)
                    && cortos.len() < CORTOS
                {
                    cortos.push(*c);
                }
                if !direcciones.contains(bssid) && direcciones.len() < DIRECCIONES && bssid[0] & 1 == 0 {
                    direcciones.push(*bssid);
                }
            }
            sufijo.b(cortos.len() as u8).b(direcciones.len() as u8).h(0);
            for n in 0..NOMBRES {
                match ocultas.get(n) {
                    Some(s) => sufijo.b(0).b(s.len().min(32) as u8).campo(s, 32),
                    None => sufijo.ceros(34),
                };
            }
            for (mhz, activa) in &que.canales {
                let Some(numero) = numero_de(*mhz) else { continue };
                let suyos: Vec<_> = que.vecinos_6ghz.iter().filter(|v| v.0 == *mhz).collect();
                if !preferido(numero) && suyos.is_empty() && !calla {
                    continue;
                }
                let m = Self::por_vecinos(&suyos, &cortos, &direcciones, ocultas.len(), preferido(numero), *activa && !calla);
                if version >= 17 {
                    // -128: no se sabe con qué potencia deja hablar el punto.
                    lista.w(m | 2 << 30).b(numero).b(0x80);
                } else {
                    lista.w(m).b(numero).b(2);
                }
                lista.b(1).b(0);
                cuantos += 1;
            }
            if cuantos == 0 {
                return Err(Fallo::nuevo(Causa::Argumento, "ningún canal de 6 GHz donde preguntar"));
            }
        }
        for n in 0..CORTOS {
            sufijo.w(cortos.get(n).copied().unwrap_or(0));
        }
        for n in 0..DIRECCIONES {
            sufijo.bytes(&direcciones.get(n).copied().unwrap_or([0; 6]));
        }

        a.b(match (seis, self.con_ebs()) {
            (true, _) if que.nombres.iter().all(|n| n.is_empty()) => canal::PREFERIDOS_SIN_FILTRO,
            (true, _) => 0,
            (_, true) => canal::ORDENAR | canal::EBS,
            _ => canal::ORDENAR,
        });
        a.b(cuantos).b(10).b(2).campo(&lista.0, lugares * 8);
        // Una sola vuelta, ya.
        a.h(0).b(1).b(0).ceros(4).h(0).h(0);
        a.bytes(&sufijo.0);
        Ok(a)
    }

    /// Por quién se pregunta en un canal de 6 GHz: ahí no se pregunta a todos, sino
    /// a los que otros anunciaron, por su nombre corto o por su dirección.
    fn por_vecinos(suyos: &[&(u16, [u8; 6], Option<u32>)], cortos: &[u32], direcciones: &[[u8; 6]], ocultas: usize, preferido: bool, activa: bool) -> u32 {
        const SOLO_OIR: u32 = 1 << 26;
        if !activa {
            return SOLO_OIR;
        }
        let (max_cortos, max_dir) = if preferido { (2, 6) } else { (3, 9) };
        let (mut m_cortos, mut m_dir) = (0u32, 0u32);
        let (mut sobran, mut puede_oir) = (false, true);
        for (_, bssid, corto) in suyos {
            if let Some(k) = corto.and_then(|c| cortos.iter().position(|x| *x == c))
                && m_cortos.count_ones() < max_cortos
            {
                if m_cortos & 1 << k != 0 {
                    continue;
                }
                // Por dirección cabe el triple que por nombre: solo conviene el
                // nombre si no se anuncia o si ya hay varias direcciones.
                if k < ocultas || 3 * m_cortos.count_ones() <= m_dir.count_ones() {
                    puede_oir &= k >= ocultas;
                    m_cortos |= 1 << k;
                    continue;
                }
            }
            if let Some(k) = direcciones.iter().position(|d| d == bssid)
                && m_dir & 1 << k == 0
            {
                if m_dir.count_ones() < max_dir {
                    m_dir |= 1 << k;
                } else {
                    sobran = true;
                }
            }
        }
        if puede_oir && sobran || m_cortos | m_dir == 0 && !preferido { SOLO_OIR } else { m_dir | m_cortos << 16 }
    }

    /// Las de 7000 a 9000 con UMAC (7265D en adelante): la 1, la 7, la 8 y la 9.
    fn busqueda_vieja(&mut self, i: usize, que: &Buscar) -> Result<Arma, Fallo> {
        let lugares = self.u.canales_busqueda as usize;
        if que.canales.len() > lugares {
            return Err(Fallo::nuevo(Causa::Argumento, format!("{} canales en una búsqueda: caben {}", que.canales.len(), lugares)));
        }
        let (adapta, adapta2) = (self.u.api(32), self.u.api(42));
        let mut marcas = 4u16;
        if que.nombres.is_empty() {
            marcas |= 8;
        } else if Self::una_sola(que) {
            marcas |= 0x10;
        }
        if self.dice_canal() && self.u.capa(10) {
            marcas |= 0x100;
        }
        if adapta {
            marcas |= 0x2000;
        } else if !self.u.api(33) {
            marcas |= 0x400;
        }
        let t = self.turnos(que);
        let pasiva = que.pasiva_ms.clamp(20, 110) as u8;
        let activa = if adapta { 10 } else { que.activa_ms.clamp(10, 110) as u8 };
        let presupuesto = if que.nombres.first().is_some_and(|n| !n.is_empty()) { 100 } else { 300 };
        let mut a = Arma::nueva();
        a.w(0).w(0).w(PRIORIDAD).h(marcas).b(0).b(self.interfaces[i].fw);
        if adapta2 {
            a.b(activa).b(0).b(if self.u.api(57) { 8 } else { 0 }).b(2).b(10).b(2).h(presupuesto);
            a.w(t.fuera).w(0).w(t.dentro).w(0).w(PRIORIDAD);
            a.b(pasiva).b(0).b(0).b(0);
        } else if adapta {
            a.b(activa).b(pasiva).b(44).b(2).b(10).b(0).h(presupuesto);
            a.w(t.fuera).w(0).w(t.dentro).w(0).w(PRIORIDAD);
        } else {
            a.b(90).b(activa).b(pasiva).b(44).w(t.fuera).w(t.dentro).w(PRIORIDAD);
        }
        a.b(if self.con_ebs() { canal::EBS } else { 0 }).b(que.canales.len() as u8).h(0);

        let extendida = self.u.api(58);
        let nombres = (1u32 << que.nombres.len().min(NOMBRES)) - 1;
        let mut lista = Arma::nueva();
        for (mhz, activa) in &que.canales {
            let (Some(banda), Some(numero)) = (Banda::de_mhz(*mhz), numero_de(*mhz)) else { continue };
            lista.w(if *activa { nombres } else { 0 }).b(numero);
            if extendida {
                lista.b(banda_fw(banda)).b(1).b(0);
            } else {
                lista.b(1).h(0);
            }
        }
        a.campo(&lista.0, lugares * 8);
        a.h(0).b(1).b(0).ceros(4).h(0).h(0);
        self.sonda(que).poner(&mut a, extendida);
        Self::nombres(&mut a, que);
        Ok(a)
    }

    /// La de los que solo tienen LMAC (7260, 3160, 7265 y 3168).
    fn busqueda_lmac(&mut self, _i: usize, que: &Buscar) -> Result<Arma, Fallo> {
        let lugares = self.u.canales_busqueda as usize;
        if que.canales.len() > lugares {
            return Err(Fallo::nuevo(Causa::Argumento, format!("{} canales en una búsqueda: caben {}", que.canales.len(), lugares)));
        }
        let mut marcas = 1u32 | 0x80;
        if que.nombres.is_empty() {
            marcas |= 2;
        } else if Self::una_sola(que) {
            marcas |= 4;
        }
        if self.dice_canal() && self.u.capa(10) {
            marcas |= 0x40;
        }
        let rx = u16::from(self.antenas_rx & 7);
        let t = self.turnos(que);
        let primera = que.canales.first().and_then(|c| Banda::de_mhz(c.0)).unwrap_or_default();
        let mut a = Arma::nueva();
        a.w(0).b(que.canales.len() as u8).b(que.activa_ms.clamp(10, 110) as u8).b(que.pasiva_ms.clamp(20, 110) as u8).b(44).b(90).b(0);
        a.h(1 | rx << 1 | rx << 4 | rx << 7).w(marcas).w(t.fuera).w(t.dentro);
        // Que entregue las de grupo y las balizas de otros.
        a.w(u32::from(banda_fw(primera))).w(1 << 2 | 1 << 6);
        for x100k in [10, 60] {
            let antena = self.antena(if x100k == 10 { Banda::G2 } else { Banda::G5 });
            let tasa = al_chip(&Tasa::Legado { x100k, preambulo_corto: false }, antena, false, self.escrita);
            // El firmware numera; sin mirar el Bluetooth.
            a.w(0x2000 | 0x1000).w(tasa).b(self.viejo.auxiliar.unwrap_or(0xff)).ceros(3);
        }
        let nombres = Self::nombres(&mut a, que) << 1;
        a.w(PRIORIDAD).w(1).w(0);
        a.h(0).b(1).b(1).ceros(4);
        if self.con_ebs() {
            a.h(7).h(5).h(7).h(1);
        } else {
            a.ceros(8);
        }
        let mut lista = Arma::nueva();
        for (mhz, activa) in &que.canales {
            let Some(numero) = numero_de(*mhz) else { continue };
            lista.w(1 << 28 | if *activa { nombres } else { 0 }).h(u16::from(numero)).h(1).w(0);
        }
        a.campo(&lista.0, lugares * 12);
        self.sonda(que).poner(&mut a, false);
        Ok(a)
    }

    /// Corta la búsqueda. El aviso de que terminó llega como siempre, salvo que el
    /// firmware ya no la tuviera.
    pub fn cortar_busqueda(&mut self) -> Result<(), Fallo> {
        let Some(b) = &mut self.busca else { return Ok(()) };
        b.cancelada = true;
        b.resto = None;
        let sigue = if self.siete() || self.u.capa(2) {
            self.t.orden_estado(1, 0x0e, &[0; 8])? != 2
        } else {
            self.t.orden_estado(0, 0x52, &[])? == 1
        };
        if !sigue {
            self.acabar_busqueda(true);
        }
        Ok(())
    }

    pub fn fin_busqueda(&mut self, p: &Paq) {
        self.termino(en8(&p.datos, 6), en8(&p.datos, 7));
    }

    pub fn fin_busqueda_vieja(&mut self, p: &Paq) {
        self.termino(en8(&p.datos, 2), en8(&p.datos, 3));
    }

    fn termino(&mut self, como: u8, ebs: u8) {
        // Si el EBS falló, la próxima va sin él.
        self.sin_ebs = !matches!(ebs, 0 | 3);
        let Some(b) = &mut self.busca else { return };
        let cortada = como == 2 || b.cancelada;
        if let Some(q) = b.resto.take()
            && !cortada
        {
            match self.recorrer(&q) {
                Ok(()) => return,
                Err(f) => self.diario.avisar(format!("buscar en 6 GHz: {}", f)),
            }
        }
        self.acabar_busqueda(cortada);
    }

    fn acabar_busqueda(&mut self, cancelada: bool) {
        if let Some(b) = self.busca.take() {
            self.diario.anotar(format!("búsqueda {} en {} ms", if cancelada { "cortada" } else { "completa" }, monotonico().saturating_sub(b.desde) / 1_000_000));
            self.evento(Evento::FinBusqueda { interfaz: b.interfaz, cancelada });
        }
    }

    /// Cuánto se ocupa un canal, medido al pasar por él.
    pub fn aviso_ocupacion(&mut self, p: &Paq) {
        let d = &p.datos;
        let banda = match en32(d, 4) {
            0 => Banda::G5,
            1 => Banda::G2,
            _ => Banda::G6,
        };
        let Some(mhz) = mhz_de(banda, en32(d, 0) as u8) else { return };
        // Dos medidas en -dBm; 0 no es medida.
        let ruidos: Vec<i16> = [en8(d, 8), en8(d, 9)].into_iter().filter(|r| *r != 0).map(|r| -i16::from(r)).collect();
        let ruido = if ruidos.is_empty() { 0 } else { (ruidos.iter().sum::<i16>() / ruidos.len() as i16).max(-127) as i8 };
        let o = Ocupacion {
            mhz,
            ruido,
            activo_ms: u64::from(en32(d, 12)),
            ocupado_ms: u64::from(en32(d, 16)),
            tx_ms: u64::from(en32(d, 20)),
            rx_ms: u64::from(en32(d, 24)),
        };
        self.ocupacion.retain(|x| x.mhz != mhz);
        self.ocupacion.push(o);
    }
}
