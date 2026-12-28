//! Las estaciones en el firmware (`STA_CONFIG`), sus colas, lo que reciben
//! agregado y sus claves. Con varios enlaces, una estación es una por enlace, y
//! sus colas, claves y agregaciones nombran a todas con una máscara.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::fallo::Causa;
use controlador::familias::wifi::{AccionBa, Banda, CabeceraClave, Cifrado, Clave, Estacion, EstadoEstacion, Evento, Modo, UsoClave};
use intel_wifi::{Arma, en16};

use crate::chip::{AGREGAR, CAMBIAR, Chip, Esta, Interna, QUITAR, TID_GESTION};
use crate::tlc::{ampdu, controles, flujos, relleno, smps};

/// Clases de estación del firmware.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clase {
    Pareja = 0,
    Difusion = 1,
    Grupo = 2,
}

/// El TID con que el firmware conoce la cola de gestión.
pub const FW_GESTION: u8 = 15;

mod llave {
    pub const CCMP: u32 = 2;
    pub const TKIP: u32 = 3;
    pub const GCMP: u32 = 5;
    pub const SIN_ENVIO: u32 = 8;
    pub const DE_256: u32 = 0x10;
    pub const GESTION: u32 = 0x20;
    pub const GRUPO: u32 = 0x40;
}

pub fn bit(n: u8) -> u32 {
    1u32.checked_shl(u32::from(n)).unwrap_or(0)
}

fn tid_fw(tid: usize) -> u8 {
    if tid >= TID_GESTION { FW_GESTION } else { tid as u8 }
}

impl Chip {
    // --- Estaciones -------------------------------------------------------------------

    pub fn poner_estacion(&mut self, d: &Estacion, estado: EstadoEstacion) -> Result<(), Fallo> {
        let i = self.inter(d.interfaz)?;
        let punto = self.interfaces[i].i.modo == Modo::PuntoAcceso;
        let (k, antes) = match self.estaciones.iter().position(|e| e.e.id == d.id) {
            Some(k) => {
                let antes = self.estaciones[k].estado;
                self.estaciones[k].e = d.clone();
                self.estaciones[k].estado = estado;
                (k, Some(antes))
            }
            None => {
                self.estaciones.push(Esta {
                    e: d.clone(),
                    estado,
                    fw: Vec::new(),
                    colas: [None; 9],
                    baids: [None; 8],
                    dormida: false,
                    sueltas: 0,
                    servicio: 0,
                    avisada: 0,
                    m: Default::default(),
                    ultima: biblioteca::tiempo::monotonico(),
                    claves: Vec::new(),
                    envia_con: None,
                    escala: None,
                    agrega: [None; 8],
                    secuencias: [0; 9],
                    cifra: Vec::new(),
                    fallos_seguidos: 0,
                    junta: (0, 0),
                    juntas: Vec::new(),
                    acordados: 0,
                });
                (self.estaciones.len() - 1, None)
            }
        };
        // Los datos y las tasas dependen de que el MAC ya lo sepa.
        if !punto && estado == EstadoEstacion::Autorizada && antes != Some(estado) {
            self.mandar_mac(i, CAMBIAR)?;
        }
        if antes.is_none() {
            let en: Vec<u8> = self.interfaces[i].enlaces.iter().filter(|e| e.activo).map(|e| e.datos.id).collect();
            for enlace in en {
                if d.enlaces.iter().any(|l| l.enlace == enlace)
                    && let Err(f) = self.sumar_en(k, enlace)
                {
                    self.estaciones.truncate(k);
                    return Err(f);
                }
            }
            if self.estaciones[k].fw.is_empty() {
                self.estaciones.truncate(k);
                return Err(Fallo::nuevo(Causa::Argumento, format!("la estación {} no tiene ningún enlace encendido", d.id)));
            }
            if punto {
                self.mandar_mac(i, CAMBIAR)?;
            }
            // Hasta que se sepa otra cosa, no se juntan tramas.
            self.evento(Evento::JuntaHasta { estacion: d.id, tids: 0, largo: 0 });
            return Ok(());
        }
        for n in 0..self.estaciones[k].fw.len() {
            let (enlace, sta) = self.estaciones[k].fw[n];
            self.mandar_estacion(k, enlace, sta, false)?;
            self.mandar_tasas_de(k, enlace)?;
        }
        Ok(())
    }

    /// Las tasas, por el firmware o por tabla.
    pub fn mandar_tasas_de(&mut self, k: usize, enlace: u8) -> Result<(), Fallo> {
        if self.nuevo() { self.mandar_tasas(k, enlace) } else { self.rehacer_escala(k) }
    }

    /// Le da al firmware la estación en un enlace más.
    fn sumar_en(&mut self, k: usize, enlace: u8) -> Result<(), Fallo> {
        if self.estaciones[k].en(enlace).is_some() {
            return Ok(());
        }
        let sta = self.sta_libre()?;
        self.mandar_estacion(k, enlace, sta, true)?;
        self.estaciones[k].fw.push((enlace, sta));
        self.mandar_tasas_de(k, enlace)
    }

    /// `STA_CONFIG` de una estación del servicio.
    fn mandar_estacion(&mut self, k: usize, enlace: u8, sta: u8, nueva: bool) -> Result<(), Fallo> {
        if !self.nuevo() {
            return self.mandar_estacion_vieja(k, sta, nueva);
        }
        let s = &self.estaciones[k];
        let (i, e) = self.donde(s.e.interfaz, enlace)?;
        let l = s
            .e
            .enlaces
            .iter()
            .find(|l| l.enlace == enlace)
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("la estación {} no dice cómo es en el enlace {}", s.e.id, enlace)))?;
        let puesto = &self.interfaces[i].enlaces[e];
        let punto = self.interfaces[i].i.modo == Modo::PuntoAcceso;
        let version = self.v(3, 0x0a, 1);
        let mut a = Arma::nueva();
        a.w(u32::from(sta)).w(if version >= 3 { bit(puesto.fw) } else { u32::from(puesto.fw) });
        a.bytes(&s.e.mac).h(0).bytes(&l.mac).h(0).w(Clase::Pareja as u32);
        a.w(if s.estado >= EstadoEstacion::Asociada { u32::from(s.e.aid) } else { 0 });
        a.w(0);
        // Mientras no tenga claves, las de gestión van como si estuvieran protegidas.
        a.w(u32::from(s.e.gestion_protegida || s.estado < EstadoEstacion::Autorizada));
        a.w(u32::from(flujos(l) >= 2)).w(u32::from(smps(l) == 1));
        a.w(l.he.as_ref().map_or(0, |he| u32::from(he.get(2).is_some_and(|b| b & 0x80 != 0))));
        a.w(0);
        let (largo, separa) = ampdu(l);
        a.w(separa).w(largo);
        if s.e.wmm {
            // Voz, video, fondo y normal, como van en el aire.
            let u = s.e.uapsd;
            let categorias = u32::from(u >> 2 & 1 | (u >> 3 & 1) << 1 | (u >> 1 & 1) << 2 | (u & 1) << 3);
            a.w(if s.e.por_servicio == 0 { 128 } else { u32::from(s.e.por_servicio) * 2 }).w(categorias | categorias << 4);
        } else {
            a.w(0).w(0);
        }
        for par in relleno(l, punto).iter().flatten() {
            a.bytes(par);
        }
        a.w(l.he.as_ref().map_or(0, |he| controles(he)));
        a.hasta(largo_estacion(version));
        self.orden(3, 0x0a, &a).map(drop)
    }

    fn borrar_sta(&mut self, sta: u8) -> Result<(), Fallo> {
        if !self.nuevo() {
            return self.borrar_sta_vieja(sta);
        }
        self.orden(3, 0x0c, Arma::nueva().w(u32::from(sta))).map(drop)
    }

    /// Saca de las colas del chip lo de una estación.
    pub fn tirar_de(&mut self, sta: u8) -> Result<(), Fallo> {
        if !self.nuevo() {
            let colas = self.de_fw(sta).map_or(0, |k| self.estaciones[k].colas_fw());
            return self.tirar_viejo(sta, colas);
        }
        let r = self.orden(0, 0x1e, Arma::nueva().w(u32::from(sta)).h(0xffff).h(0))?;
        for n in 0..usize::from(en16(&r, 2)).min(16) {
            let (cola, hasta) = (en16(&r, 4 + 8 * n + 2), en16(&r, 4 + 8 * n + 6));
            let fichas = self.t.reclamar(usize::from(cola), u32::from(hasta));
            self.perder(fichas);
        }
        Ok(())
    }

    pub fn sacar_estacion(&mut self, id: u16) -> Result<(), Fallo> {
        let k = self.esta(id)?;
        for (_, sta) in self.estaciones[k].fw.clone() {
            self.tirar_de(sta)?;
        }
        for tid in 0..8 {
            if self.estaciones[k].baids[tid].is_some() {
                self.dejar_de_recibir(k, tid as u8)?;
            }
        }
        let mascara = self.estaciones[k].mascara();
        for tid in 0..self.estaciones[k].colas.len() {
            if let Some(cola) = self.estaciones[k].colas[tid].take() {
                self.soltar_cola(cola, mascara, tid)?;
            }
        }
        for (indice, _) in self.estaciones[k].claves.clone() {
            self.sacar_clave_de(k, indice)?;
        }
        let interfaz = self.estaciones[k].e.interfaz;
        let i = self.inter(interfaz)?;
        let punto = self.interfaces[i].i.modo == Modo::PuntoAcceso;
        if !punto {
            // Las de grupo cuelgan de esta estación.
            for e in 0..self.interfaces[i].enlaces.len() {
                self.quitar_claves_grupo(i, e)?;
                self.interfaces[i].enlaces[e].llaves.clear();
            }
        }
        for (_, sta) in core::mem::take(&mut self.estaciones[k].fw) {
            self.borrar_sta(sta)?;
        }
        self.estaciones.remove(k);
        // El mismo número puede ser luego de otro punto.
        self.antenas.olvidar_punto(id);
        if punto {
            self.mandar_mac(i, CAMBIAR)?;
        }
        Ok(())
    }

    /// Deja la estación de una conexión de varios enlaces en estos, y a sus colas,
    /// claves y agregaciones apuntando a ellos.
    pub fn repartir_estaciones(&mut self, i: usize, enlaces: &[usize]) -> Result<(), Fallo> {
        let Some(k) = self.punto_de(self.interfaces[i].i.id) else { return Ok(()) };
        let ids: Vec<u8> = enlaces.iter().map(|e| self.interfaces[i].enlaces[*e].datos.id).collect();
        let antes = self.estaciones[k].mascara();
        for enlace in &ids {
            if self.estaciones[k].e.enlaces.iter().any(|l| l.enlace == *enlace) {
                self.sumar_en(k, *enlace)?;
            }
        }
        let despues = self.estaciones[k].fw.iter().filter(|(e, _)| ids.contains(e)).fold(0, |m, (_, s)| m | bit(*s));
        if despues == 0 {
            return Err(Fallo::nuevo(Causa::Argumento, "la estación no está en ninguno de esos enlaces"));
        }
        if antes != despues {
            for tid in 0..self.estaciones[k].colas.len() {
                if self.estaciones[k].colas[tid].is_some() {
                    self.orden(5, 0x17, Arma::nueva().w(2).w(antes).w(u32::from(tid_fw(tid))).w(despues).hasta(36))?;
                }
            }
            for (indice, banderas) in self.estaciones[k].claves.clone() {
                self.orden(5, 0x18, Arma::nueva().w(CAMBIAR).w(antes).w(despues).w(u32::from(indice)).w(banderas).hasta(LARGO_CLAVE))?;
            }
            for tid in 0..8 {
                if self.estaciones[k].baids[tid].is_some() {
                    self.orden(5, 0x16, Arma::nueva().w(1).w(antes).w(despues).w(tid as u32).hasta(LARGO_BAID))?;
                }
            }
        }
        let sobran: Vec<(u8, u8)> = self.estaciones[k].fw.iter().copied().filter(|(e, _)| !ids.contains(e)).collect();
        for (enlace, sta) in sobran {
            // Las de grupo de ese enlace cuelgan de ella.
            let (_, e) = self.donde(self.interfaces[i].i.id, enlace)?;
            self.quitar_claves_grupo(i, e)?;
            self.borrar_sta(sta)?;
            self.estaciones[k].fw.retain(|(_, s)| *s != sta);
        }
        Ok(())
    }

    /// Un contexto cambió de ancho: las tasas dependen de él.
    pub fn actualizar_anchos(&mut self, r: usize) -> Result<(), Fallo> {
        for k in 0..self.estaciones.len() {
            for (enlace, _) in self.estaciones[k].fw.clone() {
                let (i, e) = self.donde(self.estaciones[k].e.interfaz, enlace)?;
                if self.interfaces[i].enlaces[e].contexto.and_then(|c| self.radiado(c)) == Some(r) {
                    self.mandar_tasas_de(k, enlace)?;
                }
            }
        }
        Ok(())
    }

    // --- Las que solo existen para el firmware ------------------------------------------------

    /// La de difusión y la de grupo de un punto, o la de un monitor (`mac` vacía).
    pub fn crear_interna(&mut self, i: usize, e: usize, clase: Clase, mac: Option<[u8; 6]>) -> Result<Interna, Fallo> {
        if !self.nuevo() {
            return self.crear_interna_vieja(i, clase, mac);
        }
        let sta = self.sta_libre()?;
        let fw = self.interfaces[i].enlaces[e].fw;
        let version = self.v(3, 0x0a, 1);
        let mac = mac.unwrap_or([0; 6]);
        let protege = clase == Clase::Difusion && (self.siete() || self.u.capa(114));
        let mut a = Arma::nueva();
        a.w(u32::from(sta)).w(if version >= 3 { bit(fw) } else { u32::from(fw) });
        a.bytes(&mac).h(0).bytes(&mac).h(0).w(clase as u32).w(0).w(0).w(u32::from(protege));
        a.hasta(largo_estacion(version));
        self.orden(3, 0x0a, &a)?;
        let tid = match clase {
            Clase::Grupo => 0,
            _ if mac == [0; 6] => self.tid_monitor(),
            _ => FW_GESTION,
        };
        match self.abrir_cola(bit(sta), tid, usize::from(self.m.cola_min).max(16)) {
            Ok(cola) => Ok(Interna { sta, cola: Some(cola) }),
            Err(f) => {
                self.borrar_sta(sta)?;
                Err(f)
            }
        }
    }

    /// `tid`: 0 la de grupo, 15 la de difusión.
    pub fn borrar_interna(&mut self, n: Interna, tid: u8) -> Result<(), Fallo> {
        if self.nuevo() {
            self.tirar_de(n.sta)?;
        } else {
            self.tirar_viejo(n.sta, n.cola.map_or(0, |c| bit(c as u8)))?;
        }
        if let Some(cola) = n.cola {
            if self.nuevo() {
                self.cerrar_cola(cola, bit(n.sta), tid)?;
            } else {
                self.soltar_cola_vieja(cola, n.sta, tid)?;
            }
        }
        self.borrar_sta(n.sta)
    }

    pub fn poner_monitor(&mut self, i: usize, e: usize) -> Result<(), Fallo> {
        let n = self.crear_interna(i, e, Clase::Difusion, None)?;
        self.interfaces[i].enlaces[e].monitor = Some(n);
        Ok(())
    }

    pub fn sacar_monitor(&mut self, n: Interna) -> Result<(), Fallo> {
        let tid = self.tid_monitor();
        self.borrar_interna(n, tid)
    }

    fn tid_monitor(&self) -> u8 {
        if self.siete() || !self.nuevo() { TID_GESTION as u8 } else { FW_GESTION }
    }

    // --- Colas ---------------------------------------------------------------------------------

    /// Le pide al firmware una cola para esas estaciones y ese TID.
    fn abrir_cola(&mut self, estaciones: u32, tid: u8, largo: usize) -> Result<usize, Fallo> {
        let (tramite, p) = self.t.pedir_cola(largo)?;
        let mut a = Arma::nueva();
        a.w(0).w(estaciones).b(tid).ceros(3).w(0).w(u32::from(p.tamano)).d(p.tabla).d(p.anillo);
        let r = self.orden(5, 0x17, &a)?;
        if r.len() < 6 {
            return Err(Fallo::protocolo(format!("al pedir una cola el firmware contestó {} bytes", r.len())));
        }
        let cola = usize::from(en16(&r, 0));
        self.t.instalar_cola(tramite, cola, en16(&r, 4))?;
        Ok(cola)
    }

    fn cerrar_cola(&mut self, cola: usize, estaciones: u32, tid: u8) -> Result<(), Fallo> {
        self.orden(5, 0x17, Arma::nueva().w(1).w(estaciones).w(u32::from(tid)).hasta(36))?;
        let fichas = self.t.dejar_cola(cola, false)?;
        self.perder(fichas);
        Ok(())
    }

    fn soltar_cola(&mut self, cola: usize, estaciones: u32, tid: usize) -> Result<(), Fallo> {
        if self.nuevo() {
            self.cerrar_cola(cola, estaciones, tid_fw(tid))
        } else {
            self.soltar_cola_vieja(cola, estaciones.trailing_zeros() as u8, tid as u8)
        }
    }

    /// La cola de una estación y un TID (8: gestión); la primera vez la crea.
    pub fn cola_de(&mut self, k: usize, tid: usize) -> Result<usize, Fallo> {
        if let Some(c) = self.estaciones[k].colas[tid] {
            return Ok(c);
        }
        let cola = if self.nuevo() {
            let s = &self.estaciones[k];
            let largo = match tid {
                TID_GESTION => usize::from(self.m.cola_min).max(16),
                _ if s.e.enlaces.iter().any(|l| l.eht.is_some()) => 2048,
                _ if s.e.enlaces.iter().any(|l| l.he.is_some()) => 1024,
                _ => 256,
            };
            let mascara = s.mascara();
            self.abrir_cola(mascara, tid_fw(tid), largo)?
        } else {
            self.abrir_cola_vieja(k, tid)?
        };
        self.estaciones[k].colas[tid] = Some(cola);
        Ok(cola)
    }

    // --- Agregación ----------------------------------------------------------------------------

    pub fn agregar(&mut self, estacion: u16, tid: u8, que: AccionBa) -> Result<u16, Fallo> {
        let k = self.esta(estacion)?;
        if tid >= 8 {
            return Err(Fallo::nuevo(Causa::Argumento, format!("no hay TID {}", tid)));
        }
        match que {
            AccionBa::RecibirDesde { secuencia, ventana, .. } => {
                if self.estaciones[k].baids[usize::from(tid)].is_some() {
                    self.dejar_de_recibir(k, tid)?;
                }
                let baid = if self.nuevo() {
                    let mascara = self.estaciones[k].mascara();
                    let mut a = Arma::nueva();
                    a.w(0).w(mascara).b(tid).ceros(3).h(secuencia).h(ventana);
                    let r = self.t.orden_estado(5, 0x16, &a.0)?;
                    u8::try_from(r).ok().filter(|b| *b < 32).ok_or_else(|| Fallo::protocolo(format!("el firmware no pudo recibir agregado ({:#x})", r)))?
                } else {
                    self.recibir_agregado_viejo(k, tid, secuencia, ventana)?
                };
                self.estaciones[k].baids[usize::from(tid)] = Some(baid);
                Ok(0)
            }
            AccionBa::DejarDeRecibir => {
                self.dejar_de_recibir(k, tid)?;
                Ok(0)
            }
            // El firmware negocia solo lo que envía.
            _ if self.nuevo() => Err(Fallo::no_soportado("pedirle que agregue: lo hace el firmware")),
            _ => self.agregar_viejo(k, tid, que),
        }
    }

    fn dejar_de_recibir(&mut self, k: usize, tid: u8) -> Result<(), Fallo> {
        let Some(baid) = self.estaciones[k].baids[usize::from(tid)].take() else { return Ok(()) };
        if !self.nuevo() {
            return self.dejar_agregado_viejo(k, tid);
        }
        let mut a = Arma::nueva();
        a.w(2);
        if self.v(5, 0x16, 1) == 1 {
            a.w(u32::from(baid));
        } else {
            a.w(self.estaciones[k].mascara()).w(u32::from(tid));
        }
        self.orden(5, 0x16, a.hasta(LARGO_BAID)).map(drop)
    }

    // --- Claves ------------------------------------------------------------------------------------

    pub fn poner_llave(&mut self, c: &Clave) -> Result<UsoClave, Fallo> {
        let i = self.inter(c.interfaz)?;
        if c.clave.len() != c.cifrado.largo_clave() {
            return Err(Fallo::nuevo(Causa::Argumento, format!("una clave de {:?} no mide {} bytes", c.cifrado, c.clave.len())));
        }
        if !self.nuevo() {
            return self.poner_llave_vieja(i, c);
        }
        let punto = self.interfaces[i].i.modo == Modo::PuntoAcceso;
        match c.cifrado {
            Cifrado::Ccmp128 | Cifrado::Gcmp128 | Cifrado::Gcmp256 => {}
            Cifrado::Tkip if !punto => {}
            // Sin eso, el firmware no firma las balizas y el resto va por el equipo.
            Cifrado::BipCmac128 | Cifrado::BipGmac128 | Cifrado::BipGmac256 if !punto || self.u.capa(109) => {}
            _ => return Err(Fallo::no_soportado(&format!("cifrar con {:?} en este chip", c.cifrado))),
        }
        if let Some(id) = c.estacion {
            let k = self.esta(id)?;
            let mut banderas = cifra(c.cifrado);
            if self.estaciones[k].e.gestion_protegida {
                banderas |= llave::GESTION;
            }
            let mascara = self.estaciones[k].mascara();
            if self.estaciones[k].claves.iter().any(|v| v.0 == c.indice) {
                self.sacar_clave_de(k, c.indice)?;
            }
            self.mandar_clave(mascara, c, banderas)?;
            self.estaciones[k].claves.push((c.indice, banderas));
            if c.para_enviar || self.estaciones[k].envia_con.is_none() {
                self.estaciones[k].envia_con = Some(c.cifrado);
            }
        } else {
            let (_, e) = self.donde(c.interfaz, c.enlace)?;
            let l = &mut self.interfaces[i].enlaces[e];
            l.llaves.retain(|v| v.indice != c.indice);
            l.llaves.push(c.clone());
            self.poner_de_grupo(i, e, c)?;
        }
        Ok(UsoClave { cabecera: CabeceraClave::Chip, hueco_final: c.cifrado == Cifrado::Tkip, michael_equipo: false, gestion_equipo: false })
    }

    /// Pone una de grupo si su enlace ya puede llevarla; si no, queda guardada.
    fn poner_de_grupo(&mut self, i: usize, e: usize, c: &Clave) -> Result<(), Fallo> {
        let x = &self.interfaces[i];
        let l = &x.enlaces[e];
        let gestion = c.indice >= 4;
        let quien = match x.i.modo {
            Modo::Estacion => self.punto_de(x.i.id).and_then(|k| self.estaciones[k].en(l.datos.id)),
            Modo::PuntoAcceso if gestion => l.difusion.map(|n| n.sta),
            Modo::PuntoAcceso => l.grupo.map(|n| n.sta),
            Modo::Monitor => None,
        };
        let Some(sta) = quien else { return Ok(()) };
        let mut banderas = cifra(c.cifrado) | llave::GRUPO;
        if matches!(c.indice, 4 | 5) {
            banderas |= llave::GESTION;
        }
        if self.siete() && x.i.modo == Modo::Estacion {
            banderas |= llave::SIN_ENVIO;
        }
        // El firmware lleva una sola de integridad de gestión por enlace.
        let vieja = if matches!(c.indice, 4 | 5) { l.integridad } else { None };
        let sobran: Vec<(u8, u32, u32)> = l.claves.iter().copied().filter(|v| v.0 == c.indice || Some(v.0) == vieja).collect();
        for v in sobran {
            self.quitar_puesta(i, e, v)?;
        }
        self.mandar_clave(bit(sta), c, banderas)?;
        let l = &mut self.interfaces[i].enlaces[e];
        l.claves.push((c.indice, bit(sta), banderas));
        if matches!(c.indice, 4 | 5) {
            l.integridad = Some(c.indice);
        }
        Ok(())
    }

    /// Las guardadas de un enlace que acaba de encenderse.
    pub fn poner_claves_grupo(&mut self, i: usize, e: usize) -> Result<(), Fallo> {
        if !self.nuevo() {
            return self.poner_grupo_viejo(i, e);
        }
        for c in self.interfaces[i].enlaces[e].llaves.clone() {
            if !self.interfaces[i].enlaces[e].claves.iter().any(|v| v.0 == c.indice) {
                self.poner_de_grupo(i, e, &c)?;
            }
        }
        Ok(())
    }

    pub fn quitar_claves_grupo(&mut self, i: usize, e: usize) -> Result<(), Fallo> {
        for v in self.interfaces[i].enlaces[e].claves.clone() {
            self.quitar_puesta(i, e, v)?;
        }
        Ok(())
    }

    pub fn quitar_puesta(&mut self, i: usize, e: usize, v: (u8, u32, u32)) -> Result<(), Fallo> {
        if self.nuevo() {
            self.orden(5, 0x18, Arma::nueva().w(QUITAR).w(v.1).w(u32::from(v.0)).w(v.2).hasta(LARGO_CLAVE))?;
        } else {
            self.quitar_puesta_vieja(i, v)?;
        }
        let l = &mut self.interfaces[i].enlaces[e];
        l.claves.retain(|c| c.0 != v.0);
        if l.integridad == Some(v.0) {
            l.integridad = None;
        }
        Ok(())
    }

    /// `SEC_KEY`.
    fn mandar_clave(&mut self, estaciones: u32, c: &Clave, banderas: u32) -> Result<(), Fallo> {
        let tkip = c.cifrado == Cifrado::Tkip;
        let mut a = Arma::nueva();
        a.w(AGREGAR).w(estaciones).w(u32::from(c.indice)).w(banderas);
        a.campo(if tkip { &c.clave[..16] } else { &c.clave }, 32);
        if tkip {
            // La estación recibe con la del autenticador y envía con la suya.
            a.bytes(&c.clave[16..24]).bytes(&c.clave[24..32]);
        } else {
            a.ceros(16);
        }
        a.d(c.rsc).d(0);
        let r = self.orden(5, 0x18, &a).map(drop);
        a.0.fill(0);
        core::hint::black_box(&a.0);
        r
    }

    pub fn sacar_clave_de(&mut self, k: usize, indice: u8) -> Result<(), Fallo> {
        let Some(n) = self.estaciones[k].claves.iter().position(|v| v.0 == indice) else { return Ok(()) };
        let (_, banderas) = self.estaciones[k].claves.remove(n);
        if self.estaciones[k].claves.is_empty() {
            self.estaciones[k].envia_con = None;
        }
        if !self.nuevo() {
            return self.sacar_clave_vieja(k, indice, banderas);
        }
        let mascara = self.estaciones[k].mascara();
        self.orden(5, 0x18, Arma::nueva().w(QUITAR).w(mascara).w(u32::from(indice)).w(banderas).hasta(LARGO_CLAVE)).map(drop)
    }

    pub fn sacar_llave(&mut self, interfaz: u8, estacion: Option<u16>, enlace: u8, indice: u8) -> Result<(), Fallo> {
        if let Some(id) = estacion {
            let k = self.esta(id)?;
            return self.sacar_clave_de(k, indice);
        }
        let (i, e) = self.donde(interfaz, enlace)?;
        self.interfaces[i].enlaces[e].llaves.retain(|c| c.indice != indice);
        let puesta = self.interfaces[i].enlaces[e].claves.iter().copied().find(|v| v.0 == indice);
        puesta.map_or(Ok(()), |v| self.quitar_puesta(i, e, v))
    }

    // --- Descripción ------------------------------------------------------------------------------

    pub fn contar_estaciones(&self) -> Vec<String> {
        let banda = |s: &Esta| s.fw.first().and_then(|(l, _)| self.donde(s.e.interfaz, *l).ok()).and_then(|(i, e)| self.canal_de(i, e)).map_or(Banda::G2, |c| c.banda);
        self.estaciones
            .iter()
            .map(|s| {
                format!(
                    "estación {} ({:?}, {}): {:?} en el firmware, colas {:?}, recibe agregado {:?}",
                    s.e.id,
                    s.estado,
                    banda(s).texto(),
                    s.fw,
                    s.colas.iter().flatten().collect::<Vec<_>>(),
                    s.baids.iter().flatten().collect::<Vec<_>>()
                )
            })
            .collect()
    }
}

/// Bytes de `SEC_KEY` y de `RX_BAID_ALLOCATION_CONFIG` con su parte más larga.
const LARGO_CLAVE: usize = 80;
const LARGO_BAID: usize = 16;

/// Los de `STA_CONFIG`.
fn largo_estacion(version: u8) -> usize {
    match version {
        0 | 1 => 96,
        2 => 104,
        _ => 112,
    }
}


fn cifra(c: Cifrado) -> u32 {
    match c {
        Cifrado::Tkip => llave::TKIP,
        Cifrado::Gcmp128 | Cifrado::BipGmac128 => llave::GCMP,
        Cifrado::Gcmp256 | Cifrado::BipGmac256 => llave::GCMP | llave::DE_256,
        _ => llave::CCMP,
    }
}

/// La interna de un punto que manda lo de grupo que se guarda hasta el DTIM.
pub const MAC_GRUPO: [u8; 6] = [3, 0, 0, 0, 0, 0];
pub const MAC_DIFUSION: [u8; 6] = [0xff; 6];

