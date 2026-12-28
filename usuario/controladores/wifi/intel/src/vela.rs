//! Despertar al equipo por la red: mientras la máquina duerme el firmware sigue
//! unido al punto, contesta la renovación de la clave de grupo y las preguntas ARP, y
//! levanta la señal PCI (PME) cuando llega lo que se le pidió.
//!
//! Al volver se carga el firmware de nuevo y el servicio se conecta otra vez: solo se
//! aprovecha saber si fue el wifi quien despertó a la máquina.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::wifi::{Cifrado, ClaveDormida, Despertar, EstadoEstacion, Modo};
use intel_wifi::{Arma, en16};

use crate::chip::Chip;

mod filtro {
    pub const MAGICO: u32 = 1 << 0;
    pub const PATRON: u32 = 1 << 1;
    pub const SIN_BALIZAS: u32 = 1 << 2;
    pub const DESPEDIDA: u32 = 1 << 3;
    pub const CUATRO_VIAS: u32 = 1 << 6;
}

const PATRONES: usize = 20;
const PATRON_MIN: usize = 16;
const PATRON_MAX: usize = 128;

/// Cómo nombra el firmware un cifrado.
fn cifrado_fw(c: Cifrado) -> u32 {
    match c {
        Cifrado::Ccmp128 | Cifrado::Ccmp256 | Cifrado::BipCmac128 | Cifrado::BipCmac256 => 2,
        Cifrado::Tkip => 3,
        Cifrado::Gcmp128 | Cifrado::Gcmp256 | Cifrado::BipGmac128 | Cifrado::BipGmac256 => 5,
        _ => 0,
    }
}

/// Un patrón como lo toma el firmware: siempre desde el principio de la trama, así
/// que lo que va antes entra sin compararse.
fn patron(desde: u16, mascara: &[u8], bytes: &[u8]) -> Option<Arma> {
    let desde = usize::from(desde);
    let largo = desde.checked_add(bytes.len())?.max(PATRON_MIN);
    if bytes.is_empty() || largo > PATRON_MAX {
        return None;
    }
    let (mut m, mut b) = ([0u8; PATRON_MAX / 8], [0u8; PATRON_MAX]);
    for (n, v) in bytes.iter().enumerate() {
        if mascara.get(n / 8).is_some_and(|x| x >> (n % 8) & 1 != 0) {
            let en = desde + n;
            m[en / 8] |= 1 << (en % 8);
            b[en] = *v;
        }
    }
    let mut a = Arma::nueva();
    a.bytes(&m).bytes(&b).b(largo.div_ceil(8) as u8).b(largo as u8).h(0);
    Some(a)
}

impl Chip {
    /// El firmware sabe seguir solo sin cargar otra imagen.
    pub fn sabe_velar(&self) -> bool {
        self.u.capa(17) && self.t.puede_despertar()
    }

    /// Deja dicho con qué despertar la próxima vez que duerma.
    pub fn preparar_vela(&mut self, que: &Despertar) -> Result<(), Fallo> {
        self.vela = None;
        if *que == Despertar::default() {
            return Ok(());
        }
        if !self.sabe_velar() {
            return Err(Fallo::no_soportado("despertar al equipo con este firmware o en esta ranura"));
        }
        if !que.magico && !que.desconexion && !que.cuatro_vias && que.patrones.is_empty() {
            return Err(Fallo::no_soportado("velar sin nada que esperar"));
        }
        if que.patrones.len() > PATRONES || que.patrones.iter().any(|(d, m, b)| patron(*d, m, b).is_none()) {
            return Err(Fallo::no_soportado("más de 20 patrones, o uno vacío o que pasa de 128 bytes"));
        }
        if que.pareja.iter().chain(&que.grupos).any(|c| !matches!(c.cifrado, Cifrado::Ccmp128 | Cifrado::Gcmp128 | Cifrado::Gcmp256)) {
            return Err(Fallo::no_soportado("despertar al equipo desde una red con TKIP o WEP"));
        }
        self.vela = Some(que.clone());
        Ok(())
    }

    /// Le entrega la conexión al firmware y lo deja velando. Si falla hay que
    /// apagarlo como siempre.
    pub fn velar(&mut self, que: &Despertar) -> Result<(), Fallo> {
        if self.interfaces.iter().any(|x| x.i.modo != Modo::Estacion) {
            return Err(Fallo::no_soportado("despertar al equipo siendo también punto de acceso o monitor"));
        }
        let k = self.estaciones.iter().position(|s| s.estado == EstadoEstacion::Autorizada);
        let k = k.ok_or_else(|| Fallo::no_soportado("despertar al equipo sin conexión"))?;
        let i = self.inter(self.estaciones[k].e.interfaz)?;
        // El firmware vela en un solo enlace.
        self.volver_a_uno(i, "la máquina se duerme");
        let (enlace, sta) = match &self.estaciones[k].fw[..] {
            [(enlace, sta)] => (*enlace, *sta),
            _ => return Err(Fallo::no_soportado("despertar al equipo con varios enlaces a la vez")),
        };
        // Un enlace no puede tener más de dos claves de grupo en uso.
        let mut que = que.clone();
        que.grupos.retain(|g| g.enlace == enlace);
        let sobran = que.grupos.len().saturating_sub(2);
        que.grupos.drain(..sobran);
        let que = &que;
        // La cola por la que contesta mientras vela.
        self.cola_de(k, 0)?;

        self.decir_cuentas(que, sta)?;
        self.decir_llaves(que, sta)?;
        self.decir_vela(que, k, i, sta)?;
        self.decir_patrones(que, sta)?;
        self.decir_direccion(que, i, sta)?;
        self.energia_mac(i)?;
        // Después de esta el firmware ya no toma órdenes.
        self.orden(0, 0xd3, Arma::nueva().w(if self.siete() { 0 } else { 10_000_000 }).w(0).w(0))?;
        self.t.velar()
    }

    /// Hasta qué número se vio con cada clave, para que no acepte repetidas.
    fn decir_cuentas(&mut self, que: &Despertar, sta: u8) -> Result<(), Fallo> {
        let falta = if self.siete() { 5 } else { 0 };
        let mut a = Arma::nueva();
        let cuentas = |a: &mut Arma, c: Option<&ClaveDormida>, cuantas: usize| {
            for t in 0..cuantas {
                a.d(c.and_then(|c| c.vistos.get(t)).copied().unwrap_or(0));
            }
        };
        match self.v(0, 0xe2, falta) {
            5 => {
                cuentas(&mut a, que.pareja.as_ref(), 8);
                let mut lugar = [0xffu8; 4];
                for n in 0..2 {
                    let g = que.grupos.get(n);
                    cuentas(&mut a, g, 8);
                    if let Some(g) = g {
                        lugar[usize::from(g.indice & 3)] = n as u8;
                    }
                }
                a.w(u32::from(sta)).bytes(&lugar);
            }
            0 | 2 => {
                cuentas(&mut a, que.pareja.as_ref(), 16);
                // Solo cabe una: la que está en uso, que es la última.
                cuentas(&mut a, que.grupos.last(), 16);
                a.d(que.pareja.as_ref().map_or(0, |c| c.enviado));
            }
            v => return Err(Fallo::no_soportado(&format!("la versión {} de las cuentas de las claves", v))),
        }
        if que.pareja.is_none() && que.grupos.is_empty() {
            return Ok(());
        }
        self.orden(0, 0xe2, &a).map(drop)
    }

    /// Con qué contesta cuando el punto renueva la clave de grupo.
    fn decir_llaves(&mut self, que: &Despertar, sta: u8) -> Result<(), Fallo> {
        let Some((kek, kck, contador)) = &que.grupo else { return Ok(()) };
        if kek.len() > 32 || kck.len() > 32 {
            return Err(Fallo::no_soportado("claves del saludo de más de 32 bytes"));
        }
        let version = self.v(0, 0xe4, if self.siete() { 4 } else { 2 });
        if !(2..=5).contains(&version) {
            return Err(Fallo::no_soportado(&format!("la versión {} de las claves del saludo", version)));
        }
        let mut a = Arma::nueva();
        if version >= 4 {
            a.w(u32::from(sta));
        }
        a.campo(kck, 32).campo(kek, 32).h(kck.len() as u16).h(kek.len() as u16).d(*contador);
        if version >= 3 {
            let de = |c: Option<Cifrado>| c.map_or(0, cifrado_fw);
            a.w(que.akm).w(de(que.grupos.last().map(|g| g.cifrado))).w(de(que.gestion)).w(de(que.balizas));
        }
        if version == 5 {
            a.w(0);
        }
        self.orden(0, 0xe4, &a).map(drop)
    }

    /// `WOWLAN_CONFIGURATION`.
    fn decir_vela(&mut self, que: &Despertar, k: usize, i: usize, sta: u8) -> Result<(), Fallo> {
        let mut espera = 0;
        for (si, bit) in [
            (que.magico, filtro::MAGICO),
            (!que.patrones.is_empty(), filtro::PATRON),
            (que.desconexion, filtro::SIN_BALIZAS | filtro::DESPEDIDA),
            (que.cuatro_vias, filtro::CUATRO_VIAS),
        ] {
            if si {
                espera |= bit;
            }
        }
        // Que no lo despierten la difusión de NetBIOS ni la de DHCP.
        let marcas = 0xe | u8::from(que.gestion.is_some()) | if que.balizas.is_some() { 0x20 } else { 0 };
        let ht = u8::from(self.estaciones[k].e.enlaces.first().is_some_and(|l| l.ht.is_some()));
        let version = self.v(0, 0xe1, 0);
        let mut a = Arma::nueva();
        a.w(espera);
        if version > 6 || self.siete() {
            a.b(0).b(ht).b(0).b(marcas).b(sta).ceros(3);
        } else {
            // El firmware suma uno antes de usarlas: se le da la última usada.
            let suelta = if version < 6 {
                let r = self.orden(0, 0x2d, Arma::nueva().w(1).w(u32::from(self.interfaces[i].fw)).w(0))?;
                if r.len() < 2 {
                    return Err(Fallo::protocolo("el firmware no dijo por qué secuencia va"));
                }
                en16(&r, 0).wrapping_sub(0x10)
            } else {
                0
            };
            a.h(suelta);
            for t in 0..8 {
                a.h((self.estaciones[k].secuencias[t] << 4).wrapping_sub(0x10));
            }
            a.b(0).b(ht).b(0).b(marcas).b(sta).b(0);
        }
        self.orden(0, 0xe1, &a).map(drop)
    }

    fn decir_patrones(&mut self, que: &Despertar, sta: u8) -> Result<(), Fallo> {
        if que.patrones.is_empty() {
            return Ok(());
        }
        let con_tipo = self.siete() || self.u.api(53);
        let mut a = Arma::nueva();
        if con_tipo {
            a.b(que.patrones.len() as u8).b(if self.siete() || self.v(0, 0xe0, 0) >= 3 { sta } else { 0 }).h(0);
        } else {
            a.w(que.patrones.len() as u32);
        }
        for p in que.patrones.iter().filter_map(|(d, m, b)| patron(*d, m, b)) {
            if con_tipo {
                a.w(0);
            }
            a.bytes(&p.0);
        }
        self.orden(0, 0xe0, &a).map(drop)
    }

    /// La dirección por la que contesta ARP mientras vela: sin eso el router la olvida
    /// y lo que va dirigido a ella deja de llegar.
    fn decir_direccion(&mut self, que: &Despertar, i: usize, sta: u8) -> Result<(), Fallo> {
        let version = self.v(0, 0xd4, 0);
        let marcas = self.u.banderas;
        // Lo que sigue a lo común, según la forma que tome este firmware.
        let resto = match () {
            _ if self.siete() => 404,
            _ if marcas & 1 << 15 != 0 => 164,
            _ if marcas & 1 << 16 != 0 => 404,
            _ if marcas & 1 << 10 != 0 => 138,
            _ => 72,
        };
        let mut a = Arma::nueva();
        if self.siete() || version >= 4 && resto == 404 {
            a.w(u32::from(sta));
        }
        let btm = if self.siete() || self.u.capa(113) { 0x10 } else { 0 };
        let arp = que.direccion.filter(|d| *d != [0; 4]);
        a.w(btm | if arp.is_some() { 0b101 } else { 0 }).w(0).bytes(&arp.unwrap_or_default());
        a.campo(if arp.is_some() { &self.interfaces[i].i.mac } else { &[] }, 6).h(0).ceros(resto);
        self.orden(0, 0xd4, &a).map(drop)
    }

    /// Duerme velando, si se pidió. Devuelve lo que se hizo; `None`: hay que
    /// apagarlo.
    pub fn dormir_en_vela(&mut self) -> (Option<String>, Vec<String>) {
        let mut notas = Vec::new();
        let Some(que) = self.vela.take() else { return (None, notas) };
        if !self.corre || self.t.ausente {
            return (None, notas);
        }
        if let Err(f) = self.velar(&que) {
            notas.push(format!("{}: no quedó esperando para despertar al equipo: {}", self.m.nombre, f));
            return (None, notas);
        }
        self.en_vela = true;
        if let Some(Err(f)) = self.plataforma.despertar(true) {
            notas.push(format!("{}: el ACPI no dejó armar su línea para despertar: {}", self.m.nombre, f));
        }
        (Some(format!("{}: sigue unido a la red para despertar al equipo", self.m.nombre)), notas)
    }

    /// La máquina volvió. Dice si la despertó el wifi.
    pub fn dejar_vela(&mut self) -> Option<Result<bool, Fallo>> {
        if !core::mem::take(&mut self.en_vela) {
            return None;
        }
        let _ = self.plataforma.despertar(false);
        Some(self.t.dejar_vela())
    }
}
