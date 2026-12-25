//! VDM estructurados: descubrir al otro lado y a su cable, entrar y salir de
//! modos alternos, DisplayPort y la entrada a USB4.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::{Datos, Espera, Intencion, Motor, Suceso, Tras};
use crate::mensaje::{Mensaje, Sop, control, datos};
use crate::plazos;
use crate::vdm::{self, Cabecera, SVID_DP, SVID_PD, SVID_TBT, Tipo, orden};

impl Motor {
    /// Tras el primer contrato, o tras un canje de datos: quien manda los datos
    /// pregunta qué hay al otro lado.
    pub(super) fn descubrir(&mut self) {
        if self.datos != Datos::Anfitrion {
            return;
        }
        if self.vconn && self.conocido.cable.is_none() {
            self.intenciones.push_back(Intencion::CablePrimero);
        }
        if self.conocido.identidad.is_none() {
            self.intenciones.push_back(Intencion::Identidad);
        }
    }

    pub(super) fn olvidar_modos(&mut self) {
        let habia = !self.conocido.activos.is_empty() || self.conocido.usb4;
        self.conocido.activos.clear();
        self.conocido.svids.clear();
        self.conocido.modos.clear();
        self.conocido.pantalla = Default::default();
        self.conocido.usb4 = false;
        if habia {
            self.suceso(Suceso::Pantalla);
        }
    }

    fn version_vdm(&self) -> u8 {
        u8::from(self.revision >= 2)
    }

    fn pedir_vdm(&mut self, sop: Sop, svid: u16, o: u8, posicion: u8, vdos: &[u32], ahora: u64) {
        let mut objetos = alloc::vec![Cabecera::pedir(svid, o, posicion, self.version_vdm()).escribir()];
        objetos.extend_from_slice(vdos);
        let plazo = match o {
            orden::ENTRAR | orden::SALIR => plazos::ENTRADA_A_MODO,
            _ => plazos::RESPUESTA_VDM,
        };
        let tras = Tras::Esperar(Espera::Vdm { sop, svid, orden: o }, plazo);
        self.enviar_datos(sop, datos::VENDOR_DEFINED, objetos, tras, ahora);
    }

    pub(super) fn empezar_alterno(&mut self, i: Intencion, ahora: u64) {
        match i {
            Intencion::CablePrimero if self.vconn => self.pedir_vdm(Sop::SopPrima, SVID_PD, orden::IDENTIDAD, 0, &[], ahora),
            Intencion::Identidad => self.pedir_vdm(Sop::Sop, SVID_PD, orden::IDENTIDAD, 0, &[], ahora),
            Intencion::Svids => self.pedir_vdm(Sop::Sop, SVID_PD, orden::SVIDS, 0, &[], ahora),
            Intencion::Modos(svid) => self.pedir_vdm(Sop::Sop, svid, orden::MODOS, 0, &[], ahora),
            Intencion::Entrar(svid, pos) => {
                let vdo = if svid == SVID_TBT {
                    let aparato = self.modo(svid, pos).unwrap_or(0);
                    let activo = self.conocido.cable.as_ref().and_then(|c| c.cable()).is_some_and(|c| c.activo);
                    // No se le preguntan sus modos al cable: cable a velocidad de USB 3.2 Gen 1.
                    Some(vdm::tbt_entrada(aparato, 1 << 16, activo))
                } else {
                    None
                };
                self.pedir_vdm(Sop::Sop, svid, orden::ENTRAR, pos, vdo.as_slice(), ahora);
            }
            Intencion::Salir(svid, pos) => self.pedir_vdm(Sop::Sop, svid, orden::SALIR, pos, &[], ahora),
            Intencion::EstadoDp => {
                if let Some(pos) = self.activo(SVID_DP) {
                    // Esta punta es la que manda la señal (DFP_D conectada).
                    self.pedir_vdm(Sop::Sop, SVID_DP, orden::DP_ESTADO, pos, &[1], ahora);
                }
            }
            Intencion::ConfigurarDp => {
                if let (Some(pos), pin) = (self.activo(SVID_DP), self.conocido.pantalla.pin)
                    && pin != 0
                {
                    self.pedir_vdm(Sop::Sop, SVID_DP, orden::DP_CONFIGURAR, pos, &[vdm::dp_configuracion(pin)], ahora);
                }
            }
            Intencion::Usb4 => {
                let cable = self.conocido.cable.as_ref().and_then(|c| c.cable());
                let eudo = vdm::entrar_usb4(cable.as_ref(), self.conf.dp_pines != 0, self.conf.tbt);
                let tras = Tras::Esperar(Espera::AceptaUsb4, plazos::ENTRADA_A_USB4);
                self.enviar_datos(Sop::Sop, datos::ENTER_USB, alloc::vec![eudo], tras, ahora);
            }
            _ => {}
        }
    }

    fn activo(&self, svid: u16) -> Option<u8> {
        self.conocido.activos.iter().find(|m| m.0 == svid).map(|m| m.1)
    }

    fn modo(&self, svid: u16, pos: u8) -> Option<u32> {
        let lista = &self.conocido.modos.iter().find(|m| m.0 == svid)?.1;
        lista.get(usize::from(pos.checked_sub(1)?)).copied()
    }

    pub(super) fn vdm_recibido(&mut self, m: &Mensaje, ahora: u64) {
        let Some(&primero) = m.objetos.first() else { return };
        let c = Cabecera::leer(primero);
        if !c.estructurado {
            if m.sop == Sop::Sop && self.revision >= 2 {
                self.no_soportado(ahora);
            }
            return;
        }
        let resto = m.objetos.get(1..).unwrap_or(&[]);
        if c.tipo == Tipo::Pide {
            self.vdm_pedido(m.sop, c, resto, ahora);
            return;
        }
        let Some(Espera::Vdm { sop, svid, orden: o }) = self.espera else { return };
        if sop != m.sop || svid != c.svid || o != c.orden {
            return;
        }
        self.dejar_de_esperar();
        match c.tipo {
            Tipo::Acepta => self.vdm_aceptado(m.sop, c, resto, ahora),
            Tipo::Ocupado if self.repeticiones < plazos::CUENTA_VDM => {
                self.repeticiones += 1;
                self.repetir_vdm(m.sop, svid, o, c.posicion);
                self.poner(super::Reloj::Pausa, ahora + plazos::OCUPADO_VDM);
            }
            _ => {
                if matches!(o, orden::ENTRAR | orden::DP_CONFIGURAR) {
                    self.fallo(format!("el otro lado rechazó la orden {} del modo {:04x}", o, svid));
                }
            }
        }
    }

    fn repetir_vdm(&mut self, sop: Sop, svid: u16, o: u8, pos: u8) {
        let i = match o {
            orden::IDENTIDAD if sop != Sop::Sop => Intencion::CablePrimero,
            orden::IDENTIDAD => Intencion::Identidad,
            orden::SVIDS => Intencion::Svids,
            orden::MODOS => Intencion::Modos(svid),
            orden::ENTRAR => Intencion::Entrar(svid, pos),
            orden::SALIR => Intencion::Salir(svid, pos),
            orden::DP_ESTADO => Intencion::EstadoDp,
            _ => Intencion::ConfigurarDp,
        };
        self.intenciones.push_front(i);
    }

    pub(super) fn vdm_sin_respuesta(&mut self, sop: Sop, svid: u16, o: u8) {
        // Un cable sin marca no contesta nunca; un aparato puede estar arrancando.
        if sop != Sop::Sop {
            return;
        }
        if o == orden::IDENTIDAD && self.repeticiones < plazos::CUENTA_VDM {
            self.repeticiones += 1;
            self.repetir_vdm(sop, svid, o, 0);
        } else if matches!(o, orden::ENTRAR | orden::DP_CONFIGURAR) {
            self.fallo(format!("el otro lado no contestó la orden {} del modo {:04x}", o, svid));
        }
    }

    fn vdm_aceptado(&mut self, sop: Sop, c: Cabecera, vdos: &[u32], ahora: u64) {
        self.repeticiones = 0;
        match c.orden {
            orden::IDENTIDAD => {
                let id = vdm::Identidad { objetos: vdos.to_vec() };
                if sop == Sop::Sop {
                    let modos = id.admite_modos();
                    // Capacidad de aparato del UFP VDO: bit 27, USB4.
                    let usb4 = self.conf.usb4 && id.objetos.get(3).is_some_and(|v| v & (1 << 27) != 0);
                    self.conocido.identidad = Some(id);
                    self.suceso(Suceso::Identidad);
                    if usb4 {
                        self.intenciones.push_back(Intencion::Usb4);
                    }
                    if modos {
                        self.intenciones.push_back(Intencion::Svids);
                    }
                } else {
                    self.conocido.cable = Some(id);
                    self.suceso(Suceso::Cable);
                }
            }
            orden::SVIDS => {
                let (svids, mas) = vdm::leer_svids(vdos);
                for s in svids {
                    if self.conocido.svids.len() < 32 && !self.conocido.svids.contains(&s) {
                        self.conocido.svids.push(s);
                        self.intenciones.push_back(Intencion::Modos(s));
                    }
                }
                if mas && self.conocido.svids.len() < 32 && vdos.first() != Some(&0) {
                    self.intenciones.push_front(Intencion::Svids);
                }
            }
            orden::MODOS => {
                self.conocido.modos.retain(|m| m.0 != c.svid);
                self.conocido.modos.push((c.svid, vdos.to_vec()));
                self.suceso(Suceso::Modos);
                // Como cualquier sistema, la pantalla se enciende sola.
                if c.svid == SVID_DP && self.conf.dp_automatico && self.conf.dp_pines != 0 && !self.conocido.usb4 {
                    let pos = vdos.iter().position(|&v| vdm::dp_pines_del_receptor(v) & self.conf.dp_pines != 0);
                    if let Some(p) = pos {
                        self.intenciones.push_back(Intencion::Entrar(SVID_DP, (p + 1).min(7) as u8));
                    }
                }
            }
            orden::ENTRAR => {
                if !self.conocido.activos.iter().any(|m| m.0 == c.svid) {
                    self.conocido.activos.push((c.svid, c.posicion));
                }
                if c.svid == SVID_DP {
                    self.conocido.pantalla.dentro = true;
                    self.intenciones.push_front(Intencion::EstadoDp);
                }
                self.suceso(Suceso::Modos);
            }
            orden::SALIR => self.salio(c.svid),
            orden::DP_ESTADO => self.dp_estado(vdos.first().copied().unwrap_or(0), ahora),
            orden::DP_CONFIGURAR => {
                self.suceso(Suceso::Pantalla);
            }
            _ => {}
        }
    }

    fn salio(&mut self, svid: u16) {
        self.conocido.activos.retain(|m| m.0 != svid);
        if svid == SVID_DP {
            self.conocido.pantalla = Default::default();
            self.suceso(Suceso::Pantalla);
        }
        self.suceso(Suceso::Modos);
    }

    /// Lo que dijo el receptor de DisplayPort, al contestar o con `Attention`.
    fn dp_estado(&mut self, v: u32, ahora: u64) {
        let e = vdm::dp_estado(v);
        if !self.conocido.pantalla.dentro {
            return;
        }
        if e.quiere_salir || e.quiere_usb {
            if let Some(pos) = self.activo(SVID_DP) {
                self.intenciones.push_back(Intencion::Salir(SVID_DP, pos));
            }
            return;
        }
        let cambio = self.conocido.pantalla.hpd != e.hpd || e.hpd_irq;
        self.conocido.pantalla.hpd = e.hpd;
        if e.hpd_irq {
            self.conocido.pantalla.irq = self.conocido.pantalla.irq.wrapping_add(1);
        }
        if e.conectado && self.conocido.pantalla.pin == 0 {
            let receptor = self.activo(SVID_DP).and_then(|p| self.modo(SVID_DP, p)).map_or(0, vdm::dp_pines_del_receptor);
            match vdm::dp_elegir(receptor, self.conf.dp_pines, e.prefiere_multifuncion) {
                Some(pin) => {
                    self.conocido.pantalla.pin = pin;
                    self.intenciones.push_front(Intencion::ConfigurarDp);
                }
                None => self.fallo("DisplayPort: ninguna asignación de pines en común"),
            }
        }
        if cambio {
            self.suceso(Suceso::Pantalla);
        }
        self.avanzar(ahora);
    }

    /// Lo que pide el otro lado. Esta máquina no ofrece modos propios como UFP.
    fn vdm_pedido(&mut self, sop: Sop, c: Cabecera, vdos: &[u32], ahora: u64) {
        if sop != Sop::Sop {
            return;
        }
        if c.orden == orden::ATENCION {
            if c.svid == SVID_DP {
                self.dp_estado(vdos.first().copied().unwrap_or(0), ahora);
            }
            return;
        }
        if self.revision >= 2 && self.conocido.revision == 0 {
            self.enviar_control(control::NOT_SUPPORTED, Tras::Nada, ahora);
            return;
        }
        let no = Cabecera { tipo: Tipo::Rechaza, version: self.version_vdm(), ..c };
        self.enviar_datos(Sop::Sop, datos::VENDOR_DEFINED, alloc::vec![no.escribir()], Tras::Nada, ahora);
    }

    // --- Lo que pide el usuario ----------------------------------------------

    pub fn entrar_modo(&mut self, svid: u16, posicion: u8, ahora: u64) -> Result<(), String> {
        if self.datos != Datos::Anfitrion {
            return Err("para entrar en un modo hay que ser el anfitrión de datos".into());
        }
        if self.modo(svid, posicion).is_none() {
            return Err(format!("el otro lado no ofrece el modo {} de {:04x}", posicion, svid));
        }
        if svid == SVID_TBT && !self.conf.tbt {
            return Err("el equipo no declara Thunderbolt en este puerto".into());
        }
        if svid == SVID_DP && self.conf.dp_pines == 0 {
            return Err("el equipo no declara DisplayPort en este puerto".into());
        }
        if svid != SVID_DP && svid != SVID_TBT {
            return Err(format!("no hay controlador para el modo {:04x}", svid));
        }
        self.querer(Intencion::Entrar(svid, posicion), ahora).map_err(String::from)
    }

    pub fn salir_modo(&mut self, svid: u16, ahora: u64) -> Result<(), String> {
        let Some(pos) = self.activo(svid) else { return Err(format!("no se está en el modo {:04x}", svid)) };
        self.querer(Intencion::Salir(svid, pos), ahora).map_err(String::from)
    }

    /// Los modos ofrecidos, con su posición y si están activos.
    pub fn modos(&self) -> Vec<(u16, u8, u32, bool)> {
        let mut lista = Vec::new();
        for (svid, vdos) in &self.conocido.modos {
            for (i, &v) in vdos.iter().enumerate().take(7) {
                let pos = (i + 1) as u8;
                lista.push((*svid, pos, v, self.conocido.activos.contains(&(*svid, pos))));
            }
        }
        lista
    }
}
