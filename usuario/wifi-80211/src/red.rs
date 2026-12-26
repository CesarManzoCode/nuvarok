//! Las redes encontradas: qué dice cada baliza y cuál conviene.

use alloc::vec::Vec;

use controlador::familias::wifi::{Banda, Canal, Mac, Region, Trama};
use wifi_seguridad::rsn::Anunciada;

use crate::elementos::{capacidad, elemento, elemento_extendido, ext, extendida, id, tiene_extendida};
use crate::trama::{Cabecera, GESTION, gestion};
use crate::{canales, capacidades, mac_en, mlo, region, u16le};

/// Un punto de acceso oído.
#[derive(Clone, Debug)]
pub struct Red {
    pub bssid: Mac,
    /// Vacío si está oculto.
    pub ssid: Vec<u8>,
    pub canal: Canal,
    pub intervalo: u16,
    pub capacidad: u16,
    pub tsf: u64,
    /// Los elementos de la respuesta a la sonda si la hubo (dice el nombre de una
    /// oculta) o, si no, los de la baliza.
    pub elementos: Vec<u8>,
    /// Los de la última baliza; vacío si solo contestó sondas.
    pub baliza: Vec<u8>,
    pub seguridad: Anunciada,
    /// dBm, promediada.
    pub senal: i8,
    pub ruido: i8,
    /// Cuándo se oyó por última vez (ns monotónicos).
    pub vista: i64,
    /// Con varios BSSID en una baliza: el que la transmite, el índice y el máximo.
    pub transmisor: Option<(Mac, u8, u8)>,
    /// La dirección del MLD, su enlace y los demás enlaces, si es de varios.
    pub mld: Option<mlo::Anuncio>,
}

/// Lo que dice el nombre: oculto si está vacío o en ceros.
fn nombre(elementos: &[u8]) -> Vec<u8> {
    match elemento(elementos, id::SSID) {
        Some(s) if s.len() <= 32 && s.iter().any(|b| *b != 0) => s.to_vec(),
        _ => Vec::new(),
    }
}

impl Red {
    fn nueva(bssid: Mac, capacidad: u16, intervalo: u16, tsf: u64, elementos: &[u8], t: &Trama, ahora: i64) -> Option<Red> {
        let canal = canales::de_red(elementos, t.mhz)?;
        Some(Red {
            bssid,
            ssid: nombre(elementos),
            canal,
            intervalo: intervalo.max(1),
            capacidad,
            tsf,
            elementos: elementos.to_vec(),
            baliza: Vec::new(),
            seguridad: Anunciada::leer(elementos, capacidad & capacidad::PRIVADA != 0),
            senal: t.senal,
            ruido: t.ruido,
            vista: ahora,
            transmisor: None,
            mld: mlo::Anuncio::leer(elementos),
        })
    }

    pub fn oculta(&self) -> bool {
        self.ssid.is_empty()
    }

    pub fn elemento(&self, id: u8) -> Option<&[u8]> {
        elemento(&self.elementos, id)
    }

    pub fn wmm(&self) -> bool {
        crate::wmm::leer(&self.elementos).is_some() || self.elemento(id::HT).is_some()
    }

    /// El identificador de movilidad y si se cambia a través del punto (802.11r).
    pub fn movilidad(&self) -> Option<([u8; 2], bool)> {
        match self.elemento(id::DOMINIO)? {
            &[a, b, c, ..] => Some(([a, b], c & 1 != 0)),
            _ => None,
        }
    }

    pub fn vecinos_k(&self) -> bool {
        self.elemento(id::MEDIDAS_RADIO).and_then(|c| c.first()).is_some_and(|b| b & 0x02 != 0)
    }

    pub fn transicion_v(&self) -> bool {
        self.elemento(id::EXTENDIDAS).is_some_and(|c| tiene_extendida(c, extendida::TRANSICION))
    }

    /// El país que anuncia.
    pub fn pais(&self) -> Option<[u8; 2]> {
        match self.elemento(id::PAIS)? {
            &[a, b, ..] if a.is_ascii_uppercase() && b.is_ascii_uppercase() => Some([a, b]),
            _ => None,
        }
    }

    /// Lo ocupado que dice el punto que está su canal (0 a 255) y sus clientes.
    pub fn carga(&self) -> Option<(u8, u16)> {
        let c = self.elemento(id::CARGA)?;
        Some((*c.get(2)?, u16le(c, 0)?))
    }

    /// Cada cuántas balizas va el DTIM.
    pub fn dtim(&self) -> u8 {
        elemento(&self.baliza, id::TIM).and_then(|t| t.get(1).copied()).filter(|d| *d != 0).unwrap_or(1)
    }

    /// De 0 a 100.
    pub fn calidad(&self) -> u8 {
        calidad(self.senal)
    }

    /// Qué tan conveniente es, en Mbit/s que se esperan: lo que rinden la señal, el
    /// ancho y la norma, menos lo ocupado del canal.
    pub fn puntos(&self, region: &Region) -> u32 {
        let ruido = i32::from(if self.ruido == 0 { -92 } else { self.ruido.max(-100) });
        let canal = canales::mas_ancho(&self.canal, self.canal.ancho, |c| region::admite(region, c, false));
        let mhz = u32::from(canal.map_or(20, |c| c.ancho.mhz()));
        // Doblar el ancho dobla el ruido: 3 dB.
        let snr = i32::from(self.senal) - ruido - 3 * (mhz / 20).ilog2() as i32;
        let por_20 = match snr {
            ..=4 => 1,
            5..=8 => 7,
            9..=12 => 14,
            13..=17 => 26,
            18..=22 => 52,
            23..=26 => 65,
            27..=31 => 78,
            _ => 96,
        };
        let e = &self.elementos;
        let (norma, flujos) = if elemento_extendido(e, ext::EHT).is_some() {
            (13, 2)
        } else if elemento_extendido(e, ext::HE).is_some() {
            (12, 2)
        } else if elemento(e, id::VHT).is_some() {
            (10, 2)
        } else if elemento(e, id::HT).is_some() {
            (9, 2)
        } else {
            (7, 1)
        };
        let libre = 255 - u32::from(self.carga().map_or(64, |c| c.0)).min(230);
        por_20 * (mhz / 20) * norma * flujos * libre / 2550
    }

    /// Entra la red a lo que este equipo sabe hacer: tasas y canal.
    pub fn admisible(&self, tasas: u16, region: &Region) -> bool {
        let (_, basicas) = capacidades::leer_tasas(&self.elementos);
        basicas & !tasas == 0 && region::admite(region, &canales::reducir(&self.canal, controlador::familias::wifi::Ancho::M20), false)
    }
}

/// De 0 a 100 según los dBm: 100 desde -50 y 0 desde -100.
pub fn calidad(senal: i8) -> u8 {
    ((i32::from(senal) + 100) * 2).clamp(0, 100) as u8
}

/// La tabla de lo oído.
#[derive(Default)]
pub struct Tabla {
    pub redes: Vec<Red>,
    /// Puntos de 6 GHz de los que otra red avisó: frecuencia, BSSID y SSID corto.
    pub vecinos_6ghz: Vec<(u16, Mac, Option<u32>)>,
}

const MAX_REDES: usize = 512;

impl Tabla {
    pub const fn nueva() -> Tabla {
        Tabla { redes: Vec::new(), vecinos_6ghz: Vec::new() }
    }

    /// Atiende una baliza o una respuesta a una sonda. Contesta su BSSID.
    pub fn oir(&mut self, t: &Trama, ahora: i64) -> Option<Mac> {
        let c = Cabecera::leer(&t.datos)?;
        if c.tipo != GESTION || (c.subtipo != gestion::BALIZA && c.subtipo != gestion::RESPUESTA_SONDA) {
            return None;
        }
        let es_baliza = c.subtipo == gestion::BALIZA;
        let cuerpo = t.datos.get(c.largo..)?;
        let tsf = u64::from_le_bytes(cuerpo.get(..8)?.try_into().ok()?);
        let intervalo = u16le(cuerpo, 8)?;
        let capacidad = u16le(cuerpo, 10)?;
        let elementos = cuerpo.get(12..)?;
        if capacidad & capacidad::RED == 0 {
            return None;
        }
        let red = Red::nueva(c.a3, capacidad, intervalo, tsf, elementos, t, ahora)?;
        for (mhz, bssid, corto) in vecinos_reducidos(elementos) {
            if Banda::de_mhz(mhz) == Some(Banda::G6) && !self.vecinos_6ghz.iter().any(|v| v.1 == bssid) && self.vecinos_6ghz.len() < 64 {
                self.vecinos_6ghz.push((mhz, bssid, corto));
            }
        }
        let canal = red.canal;
        self.poner(red, es_baliza);
        for (bssid, indice, maximo, suyos) in no_transmitidos(&c.a3, elementos) {
            let cap = elemento(&suyos, id::CAPACIDAD_NO_TRANSMITIDO).and_then(|e| u16le(e, 0)).unwrap_or(capacidad);
            if let Some(mut r) = Red::nueva(bssid, cap, intervalo, tsf, &suyos, t, ahora) {
                r.canal = canal;
                r.transmisor = Some((c.a3, indice, maximo));
                self.poner(r, es_baliza);
            }
        }
        Some(c.a3)
    }

    fn poner(&mut self, mut nueva: Red, es_baliza: bool) {
        if es_baliza {
            nueva.baliza = nueva.elementos.clone();
        }
        let Some(v) = self.redes.iter_mut().find(|r| r.bssid == nueva.bssid) else {
            if self.redes.len() >= MAX_REDES {
                // Sale la que lleva más sin oírse.
                if let Some(n) = (0..self.redes.len()).min_by_key(|n| self.redes[*n].vista) {
                    self.redes.swap_remove(n);
                }
            }
            self.redes.push(nueva);
            return;
        };
        // Una baliza que oculta el nombre no borra el que dijo la respuesta.
        if es_baliza && nueva.oculta() && !v.oculta() {
            nueva.ssid = core::mem::take(&mut v.ssid);
            nueva.elementos = core::mem::take(&mut v.elementos);
        }
        if !es_baliza {
            nueva.baliza = core::mem::take(&mut v.baliza);
        }
        if nueva.senal == 0 {
            nueva.senal = v.senal;
        } else if v.senal != 0 {
            nueva.senal = ((i32::from(v.senal) * 3 + i32::from(nueva.senal)) / 4) as i8;
        }
        *v = nueva;
    }

    pub fn de(&self, bssid: &Mac) -> Option<&Red> {
        self.redes.iter().find(|r| r.bssid == *bssid)
    }

    /// Quita las que no se oyen desde `antes`, menos la que se use.
    pub fn olvidar(&mut self, antes: i64, menos: Option<&Mac>) {
        self.redes.retain(|r| r.vista >= antes || menos == Some(&r.bssid));
    }

    /// El país que dicen al menos dos redes, o la mayoría.
    pub fn pais(&self) -> Option<[u8; 2]> {
        let mut votos: Vec<([u8; 2], usize)> = Vec::new();
        for p in self.redes.iter().filter_map(Red::pais).filter(|p| region::conocido(*p)) {
            match votos.iter_mut().find(|v| v.0 == p) {
                Some(v) => v.1 += 1,
                None => votos.push((p, 1)),
            }
        }
        let total: usize = votos.iter().map(|v| v.1).sum();
        votos.into_iter().find(|v| v.1 >= 2 && v.1 * 2 > total).map(|v| v.0)
    }
}

/// Las redes del elemento Multiple BSSID: dirección, índice, máximo y sus elementos
/// ya completados con los que heredan de la que transmite.
fn no_transmitidos(bssid: &Mac, elementos: &[u8]) -> Vec<(Mac, u8, u8, Vec<u8>)> {
    let mut lista = Vec::new();
    for (i, cuerpo, _) in crate::elementos::Elementos(elementos) {
        let (true, Some((&n, sub))) = (i == id::VARIOS_BSSID, cuerpo.split_first()) else { continue };
        if !(1..=8).contains(&n) {
            continue;
        }
        for (s, perfil, _) in crate::elementos::Elementos(sub) {
            // Subelemento 0: el perfil. Uno partido entre dos elementos se omite.
            let Some(&indice) = (s == 0).then(|| elemento(perfil, id::INDICE_BSSID)?.first()).flatten() else { continue };
            if indice == 0 || u16::from(indice) >= 1 << n {
                continue;
            }
            let mut suyo = *bssid;
            let mascara = ((1u16 << n) - 1) as u8;
            suyo[5] = suyo[5] & !mascara | suyo[5].wrapping_add(indice) & mascara;
            lista.push((suyo, indice, n, heredar(elementos, perfil)));
        }
    }
    lista
}

/// Los elementos de un perfil más los de `base` que no trae y no dice que no hereda.
pub fn heredar(base: &[u8], perfil: &[u8]) -> Vec<u8> {
    let clave = |i: u8, c: &[u8]| (i, if i == 255 { c.first().copied() } else { None });
    let (mut sin, mut sin_ext): (&[u8], &[u8]) = (&[], &[]);
    if let Some((&n, resto)) = elemento_extendido(perfil, ext::NO_HEREDA).and_then(<[u8]>::split_first) {
        if let Some((a, b)) = resto.split_at_checked(usize::from(n)) {
            sin = a;
            sin_ext = b.split_first().and_then(|(m, r)| r.get(..usize::from(*m))).unwrap_or(&[]);
        }
    }
    let mut r = Vec::with_capacity(base.len());
    // El nombre va siempre primero y es el suyo.
    if let Some(s) = elemento(perfil, id::SSID) {
        crate::elementos::poner_elemento(&mut r, id::SSID, s);
    }
    for (i, c, entero) in crate::elementos::Elementos(base) {
        let suyo = crate::elementos::Elementos(perfil).any(|p| clave(p.0, p.1) == clave(i, c));
        let vedado = if i == 255 { c.first().is_some_and(|e| sin_ext.contains(e)) } else { sin.contains(&i) };
        if i != id::SSID && i != id::VARIOS_BSSID && !suyo && !vedado {
            r.extend_from_slice(entero);
        }
    }
    for (i, _, entero) in crate::elementos::Elementos(perfil) {
        if i != id::SSID {
            r.extend_from_slice(entero);
        }
    }
    r
}

/// Los vecinos de Reduced Neighbor Report: frecuencia, BSSID y SSID corto.
pub fn vecinos_reducidos(elementos: &[u8]) -> Vec<(u16, Mac, Option<u32>)> {
    let mut lista = Vec::new();
    for (i, mut d, _) in crate::elementos::Elementos(elementos) {
        if i != id::VECINOS_REDUCIDOS {
            continue;
        }
        // Cabecera (cuántos y de qué largo), clase, canal y los registros.
        while let &[cuantos, largo, clase, canal, ref resto @ ..] = d {
            let (n, l) = (usize::from(cuantos >> 4) + 1, usize::from(largo));
            let Some((mios, despues)) = resto.split_at_checked(n * l) else { break };
            d = despues;
            let (Some(mhz), true) = (canales::mhz_de_clase(clase, canal), cuantos & 3 == 0 && l >= 7) else { continue };
            for r in mios.chunks_exact(l) {
                let Some(bssid) = mac_en(r, 1) else { continue };
                let corto = matches!(l, 11..).then(|| crate::u32le(r, 7)).flatten();
                lista.push((mhz, bssid, corto));
            }
        }
    }
    lista
}

/// El CRC-32 de un nombre, que es como lo abrevian esos elementos.
pub fn ssid_corto(ssid: &[u8]) -> u32 {
    let mut c = !0u32;
    for b in ssid {
        c ^= u32::from(*b);
        for _ in 0..8 {
            c = c >> 1 ^ if c & 1 != 0 { 0xedb8_8320 } else { 0 };
        }
    }
    !c
}
