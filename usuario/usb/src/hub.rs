//! Concentradores (clase 9, USB 2 y USB 3): descriptor, energía de los
//! puertos, cambios de estado, reinicio y enumeración de lo que cuelga de
//! cada puerto.
//!
//! Un concentrador es un aparato más del controlador (tiene su ranura); lo
//! que cuelga de él lleva la cadena de ruta (`route string`: 4 bits por
//! nivel, el puerto del primer concentrador en los bits bajos) y, si es de
//! baja o plena velocidad detrás de uno de alta, el traductor de
//! transacciones (TT) del concentrador de alta velocidad.

use alloc::format;
use alloc::vec::Vec;

use biblioteca::tiempo::{Duracion, Instante};
use usb::velocidad;

use crate::clases::Completada;
use crate::descriptores::{
    ConfiguracionUsb, SolicitudControl, TipoTransferencia, solicitud, tipo, tipo_solicitud,
};
use crate::error::{Causa, ErrorUsb, R};
use crate::xhci::enumeracion::Origen;
use crate::xhci::{Controlador, pausa_ms};

/// Solicitudes de clase de concentrador y selectores de característica.
mod hub_sol {
    pub const OBTENER_ESTADO: u8 = 0;
    pub const BORRAR: u8 = 1;
    pub const FIJAR: u8 = 3;
    pub const PUERTO_REINICIO: u16 = 4;
    pub const PUERTO_ENERGIA: u16 = 8;
    pub const C_PUERTO_CONEXION: u16 = 16;
    pub const C_PUERTO_HABILITADO: u16 = 17;
    pub const C_PUERTO_SUSPENSION: u16 = 18;
    pub const C_PUERTO_SOBRECORRIENTE: u16 = 19;
    pub const C_PUERTO_REINICIO: u16 = 20;
    pub const C_PUERTO_ENLACE: u16 = 25;
    pub const C_PUERTO_CONFIGURACION: u16 = 26;
    pub const C_PUERTO_REINICIO_BH: u16 = 29;
    pub const C_CONCENTRADOR_ENERGIA_LOCAL: u16 = 0;
    pub const C_CONCENTRADOR_SOBRECORRIENTE: u16 = 1;
}

/// Estado de un concentrador.
#[derive(Debug)]
pub struct Hub {
    pub n_puertos: u8,
    /// Concentrador SuperSpeed.
    pub ss: bool,
    /// Nivel del propio concentrador (1 si cuelga de un puerto raíz).
    pub nivel: u8,
    /// Endpoint de interrupción de cambios de estado.
    pub ep_dci: u8,
    pub ep_direccion: u8,
    /// Tiempo de pensar del TT (0..3).
    pub ttt: u8,
    /// Un TT por puerto.
    pub mtt: bool,
    /// Ranura del aparato de cada puerto (índice = puerto - 1).
    pub hijos: Vec<Option<u8>>,
    /// Milisegundos entre dar energía y que sea estable.
    pub espera_energia_ms: u64,
}

/// Estado y cambios de un puerto de concentrador.
#[derive(Clone, Copy, Debug)]
struct EstadoPuerto {
    estado: u16,
    cambios: u16,
}

impl EstadoPuerto {
    fn conectado(&self) -> bool {
        self.estado & 1 != 0
    }
    fn habilitado(&self) -> bool {
        self.estado & 2 != 0
    }
    fn reiniciando(&self) -> bool {
        self.estado & (1 << 4) != 0
    }
}

fn velocidad_xhci(v: u8) -> u8 {
    match v {
        velocidad::PLENA => 1,
        velocidad::BAJA => 2,
        velocidad::ALTA => 3,
        velocidad::SUPER => 4,
        _ => 5,
    }
}

impl Controlador {
    fn pedir_clase(&mut self, ranura: u8, tipo_s: u8, req: u8, valor: u16, indice: u16, salida: &[u8], max: usize) -> R<Vec<u8>> {
        self.control(ranura, SolicitudControl::nueva(tipo_s, req, valor, indice), salida, max)
    }

    /// Deja a un concentrador recién direccionado configurado y atento a sus
    /// puertos (todavía sin recorrerlos; eso lo hace `escanear_hub`).
    pub fn configurar_hub(&mut self, ranura: u8, cfg: &ConfiguracionUsb) -> R<()> {
        let (ss, nivel, protocolo_dispositivo, velocidad_hub) = {
            let d = self.exigir_ranura(ranura)?;
            (d.info.velocidad >= velocidad::SUPER, d.nivel, d.desc.protocolo, d.info.velocidad)
        };
        let interfaz = cfg
            .principales()
            .find(|i| i.clase == 9)
            .ok_or_else(|| ErrorUsb::descriptor("sin interfaz de concentrador"))?;
        let ep = *interfaz
            .endpoints
            .iter()
            .find(|e| e.es_entrada() && e.tipo() == TipoTransferencia::Interrupcion)
            .ok_or_else(|| ErrorUsb::descriptor("el concentrador no tiene endpoint de interrupción"))?;
        // 1. Endpoint de cambios, 2. configuración.
        self.configurar_endpoints(ranura, &[ep])?;
        self.pedir_clase(
            ranura,
            tipo_solicitud::SALIDA | tipo_solicitud::ESTANDAR | tipo_solicitud::DISPOSITIVO,
            solicitud::FIJAR_CONFIGURACION,
            u16::from(cfg.valor),
            0,
            &[],
            0,
        )
        .map_err(|e| e.en("SET_CONFIGURATION del concentrador"))?;
        // 3. Los SuperSpeed piden su profundidad en el árbol.
        if ss {
            self.pedir_clase(
                ranura,
                tipo_solicitud::SALIDA | tipo_solicitud::CLASE | tipo_solicitud::DISPOSITIVO,
                solicitud::FIJAR_PROFUNDIDAD,
                u16::from(nivel.saturating_sub(1)),
                0,
                &[],
                0,
            )
            .map_err(|e| e.en("SET_HUB_DEPTH"))?;
        }
        // Un TT por puerto: alterna 1 de la interfaz 0 en los de alta velocidad con protocolo 2.
        let mut mtt = false;
        if !ss && velocidad_hub == velocidad::ALTA && protocolo_dispositivo == 2 && cfg.interfaz(interfaz.numero, 1).is_some() {
            match self.pedir_clase(
                ranura,
                tipo_solicitud::SALIDA | tipo_solicitud::ESTANDAR | tipo_solicitud::INTERFAZ,
                solicitud::FIJAR_INTERFAZ,
                1,
                u16::from(interfaz.numero),
                &[],
                0,
            ) {
                Ok(_) => mtt = true,
                Err(e) => crate::nota!("{} ranura {}: SET_INTERFACE(1) del concentrador: {}", self.nombre, ranura, e),
            }
        }
        // 4. Descriptor del concentrador.
        let (tipo_d, largo) = if ss { (tipo::CONCENTRADOR_SUPER, 12) } else { (tipo::CONCENTRADOR, 71) };
        let d = self
            .pedir_clase(
                ranura,
                tipo_solicitud::ENTRADA | tipo_solicitud::CLASE | tipo_solicitud::DISPOSITIVO,
                solicitud::OBTENER_DESCRIPTOR,
                u16::from(tipo_d) << 8,
                0,
                &[],
                largo,
            )
            .map_err(|e| e.en("descriptor del concentrador"))?;
        if d.len() < 7 || d[2] == 0 {
            return Err(ErrorUsb::descriptor(format!("descriptor de concentrador ilegible: {:02x?}", d)));
        }
        let n_puertos = d[2];
        let caracteristicas = u16::from_le_bytes([d[3], d[4]]);
        let ttt = ((caracteristicas >> 5) & 3) as u8;
        let espera_energia_ms = u64::from(d[5]) * 2;
        {
            let dev = self
                .ranuras
                .get_mut(usize::from(ranura))
                .and_then(|x| x.as_mut())
                .ok_or_else(|| ErrorUsb::nuevo("el concentrador", Causa::Desconectado))?;
            dev.configurado = true;
            dev.config = Some(cfg.clone());
            dev.hub = Some(Hub {
                n_puertos,
                ss,
                nivel,
                ep_dci: ep.dci(),
                ep_direccion: ep.direccion,
                ttt,
                mtt,
                hijos: (0..n_puertos).map(|_| None).collect(),
                espera_energia_ms,
            });
        }
        // 5. El contexto de ranura pasa a ser el de un concentrador.
        self.evaluar_concentrador(ranura)?;
        crate::nota!(
            "{} ranura {}: concentrador {} de {} puertos (características {:#06x}, TT {}, energía estable en {} ms)",
            self.nombre,
            ranura,
            if ss { "SuperSpeed" } else { "USB 2" },
            n_puertos,
            caracteristicas,
            if mtt { "múltiple" } else { "único" },
            espera_energia_ms
        );
        // 6. Se arma la lectura de cambios y se da energía a los puertos.
        let bitmap = (usize::from(n_puertos) + 8) / 8;
        self.armar_periodica(ranura, ep.direccion, bitmap.min(usize::from(ep.tamano_paquete()).max(1)), 1)?;
        for p in 1..=u16::from(n_puertos) {
            if let Err(e) = self.pedir_clase(
                ranura,
                tipo_solicitud::SALIDA | tipo_solicitud::CLASE | tipo_solicitud::OTRO,
                hub_sol::FIJAR,
                hub_sol::PUERTO_ENERGIA,
                p,
                &[],
                0,
            ) {
                if e.es_desconexion() || e.es_muerte() {
                    return Err(e);
                }
                crate::nota!("{} ranura {}: energía del puerto {}: {}", self.nombre, ranura, p, e);
            }
        }
        pausa_ms(espera_energia_ms + 100);
        Ok(())
    }

    /// Recorre todos los puertos de un concentrador recién configurado.
    pub fn escanear_hub(&mut self, ranura: u8) {
        let n = self.exigir_ranura(ranura).ok().and_then(|d| d.hub.as_ref()).map_or(0, |h| h.n_puertos);
        for p in 1..=n {
            if self.muerto || self.exigir_ranura(ranura).is_err() {
                return;
            }
            self.atender_puerto_hub(ranura, p);
        }
    }

    /// Llegó el mapa de cambios de un concentrador.
    pub fn hub_cambio(&mut self, ranura: u8, c: &Completada) {
        if !c.bien() {
            return;
        }
        let n = match self.exigir_ranura(ranura).ok().and_then(|d| d.hub.as_ref()) {
            Some(h) => h.n_puertos,
            None => return,
        };
        let bit = |i: usize| c.datos.get(i / 8).is_some_and(|b| b & (1 << (i % 8)) != 0);
        if bit(0) {
            self.cambio_concentrador(ranura);
        }
        for p in 1..=n {
            if bit(usize::from(p)) {
                if self.muerto || self.exigir_ranura(ranura).is_err() {
                    return;
                }
                self.atender_puerto_hub(ranura, p);
            }
        }
    }

    /// Cambio en el propio concentrador (energía local, sobrecorriente): se
    /// anota y se borra.
    fn cambio_concentrador(&mut self, ranura: u8) {
        match self.pedir_clase(
            ranura,
            tipo_solicitud::ENTRADA | tipo_solicitud::CLASE | tipo_solicitud::DISPOSITIVO,
            hub_sol::OBTENER_ESTADO,
            0,
            0,
            &[],
            4,
        ) {
            Ok(b) if b.len() >= 4 => {
                let cambios = u16::from_le_bytes([b[2], b[3]]);
                crate::nota!("{} ranura {}: cambio del concentrador {:#06x} (estado {:#06x})", self.nombre, ranura, cambios, u16::from_le_bytes([b[0], b[1]]));
                for (bit, sel) in [(0, hub_sol::C_CONCENTRADOR_ENERGIA_LOCAL), (1, hub_sol::C_CONCENTRADOR_SOBRECORRIENTE)] {
                    if cambios & (1 << bit) != 0 {
                        let _ = self.pedir_clase(
                            ranura,
                            tipo_solicitud::SALIDA | tipo_solicitud::CLASE | tipo_solicitud::DISPOSITIVO,
                            hub_sol::BORRAR,
                            sel,
                            0,
                            &[],
                            0,
                        );
                    }
                }
            }
            Ok(_) => {}
            Err(e) => crate::nota!("{} ranura {}: estado del concentrador: {}", self.nombre, ranura, e),
        }
    }

    fn estado_puerto(&mut self, ranura: u8, puerto: u8) -> R<EstadoPuerto> {
        let b = self.pedir_clase(
            ranura,
            tipo_solicitud::ENTRADA | tipo_solicitud::CLASE | tipo_solicitud::OTRO,
            hub_sol::OBTENER_ESTADO,
            0,
            u16::from(puerto),
            &[],
            4,
        )?;
        if b.len() < 4 {
            return Err(ErrorUsb::descriptor(format!("estado de puerto de {} bytes", b.len())));
        }
        Ok(EstadoPuerto { estado: u16::from_le_bytes([b[0], b[1]]), cambios: u16::from_le_bytes([b[2], b[3]]) })
    }

    fn borrar_cambios_hub(&mut self, ranura: u8, puerto: u8, ss: bool, cambios: u16) -> R<()> {
        let selectores: &[(u16, u16)] = if ss {
            &[
                (1 << 0, hub_sol::C_PUERTO_CONEXION),
                (1 << 3, hub_sol::C_PUERTO_SOBRECORRIENTE),
                (1 << 4, hub_sol::C_PUERTO_REINICIO),
                (1 << 5, hub_sol::C_PUERTO_REINICIO_BH),
                (1 << 6, hub_sol::C_PUERTO_ENLACE),
                (1 << 7, hub_sol::C_PUERTO_CONFIGURACION),
            ]
        } else {
            &[
                (1 << 0, hub_sol::C_PUERTO_CONEXION),
                (1 << 1, hub_sol::C_PUERTO_HABILITADO),
                (1 << 2, hub_sol::C_PUERTO_SUSPENSION),
                (1 << 3, hub_sol::C_PUERTO_SOBRECORRIENTE),
                (1 << 4, hub_sol::C_PUERTO_REINICIO),
            ]
        };
        for &(mascara, selector) in selectores {
            if cambios & mascara != 0 {
                self.pedir_clase(
                    ranura,
                    tipo_solicitud::SALIDA | tipo_solicitud::CLASE | tipo_solicitud::OTRO,
                    hub_sol::BORRAR,
                    selector,
                    u16::from(puerto),
                    &[],
                    0,
                )?;
            }
        }
        Ok(())
    }

    /// Mira un puerto de un concentrador y hace lo que falte: quitar lo que
    /// se fue, enumerar lo que llegó.
    pub fn atender_puerto_hub(&mut self, ranura: u8, puerto: u8) {
        if let Err(e) = self.atender_puerto_hub_r(ranura, puerto) {
            if e.es_desconexion() {
                crate::nota!("{} ranura {}: puerto {}: {}", self.nombre, ranura, puerto, e);
            } else {
                crate::error!("{} ranura {}: puerto {} del concentrador: {}", self.nombre, ranura, puerto, e);
            }
        }
    }

    fn atender_puerto_hub_r(&mut self, ranura: u8, puerto: u8) -> R<()> {
        let (ss, hijo) = {
            let d = self.exigir_ranura(ranura)?;
            let h = d.hub.as_ref().ok_or_else(|| ErrorUsb::nuevo("no es un concentrador", Causa::NoSoportado))?;
            (h.ss, h.hijos.get(usize::from(puerto) - 1).copied().flatten())
        };
        let e = self.estado_puerto(ranura, puerto)?;
        self.borrar_cambios_hub(ranura, puerto, ss, e.cambios)?;
        let cambio_conexion = e.cambios & 1 != 0;
        if let Some(h) = hijo
            && (cambio_conexion || !e.conectado())
        {
            crate::nota!("{} ranura {}: puerto {}: se retiró el aparato de la ranura {}", self.nombre, ranura, puerto, h);
            self.quitar_dispositivo(h, true);
        }
        let hijo = self
            .exigir_ranura(ranura)?
            .hub
            .as_ref()
            .and_then(|h| h.hijos.get(usize::from(puerto) - 1).copied().flatten());
        if !e.conectado() || hijo.is_some() {
            return Ok(());
        }
        let mut ultimo = None;
        for intento in 1..=3 {
            match self.conectar_puerto_hub(ranura, puerto) {
                Ok(()) => return Ok(()),
                Err(e) => {
                    if e.es_desconexion() || e.es_muerte() {
                        return Err(e);
                    }
                    crate::error!("{} ranura {}: puerto {}: intento {} de 3: {}", self.nombre, ranura, puerto, intento, e);
                    ultimo = Some(e);
                    pausa_ms(100);
                }
            }
        }
        Err(ultimo.unwrap_or_else(|| ErrorUsb::nuevo("conexión", Causa::Plazo)).en("se abandona el puerto"))
    }

    /// Reinicia el puerto, mide la velocidad y enumera lo que hay.
    fn conectar_puerto_hub(&mut self, ranura: u8, puerto: u8) -> R<()> {
        let (ss, ruta_hub, nivel_hub, puerto_raiz, velocidad_hub, tt_hub) = {
            let d = self.exigir_ranura(ranura)?;
            let h = d.hub.as_ref().ok_or_else(|| ErrorUsb::nuevo("no es un concentrador", Causa::NoSoportado))?;
            (h.ss, d.ruta, h.nivel, d.puerto_raiz, d.info.velocidad, d.tt)
        };
        if nivel_hub >= 6 {
            return Err(ErrorUsb::nuevo("el árbol de concentradores es demasiado profundo (máximo 5)", Causa::NoSoportado));
        }
        // Que la conexión se asiente.
        pausa_ms(100);
        let e = self.estado_puerto(ranura, puerto)?;
        self.borrar_cambios_hub(ranura, puerto, ss, e.cambios)?;
        if !e.conectado() {
            return Err(ErrorUsb::nuevo(format!("puerto {}", puerto), Causa::Desconectado));
        }
        // Reinicio.
        self.pedir_clase(
            ranura,
            tipo_solicitud::SALIDA | tipo_solicitud::CLASE | tipo_solicitud::OTRO,
            hub_sol::FIJAR,
            hub_sol::PUERTO_REINICIO,
            u16::from(puerto),
            &[],
            0,
        )?;
        let limite = Instante::ahora().mas(Duracion::desde_ms(1000));
        let e = loop {
            pausa_ms(20);
            let e = self.estado_puerto(ranura, puerto)?;
            if e.cambios & (1 << 4) != 0 && !e.reiniciando() {
                break e;
            }
            if !e.conectado() {
                return Err(ErrorUsb::nuevo(format!("puerto {}", puerto), Causa::Desconectado));
            }
            if limite.vencido() {
                return Err(ErrorUsb::plazo(format!(
                    "reinicio del puerto {} (estado {:#06x}, cambios {:#06x})",
                    puerto, e.estado, e.cambios
                )));
            }
        };
        self.borrar_cambios_hub(ranura, puerto, ss, e.cambios)?;
        if !e.conectado() {
            return Err(ErrorUsb::nuevo(format!("puerto {}", puerto), Causa::Desconectado));
        }
        if !e.habilitado() {
            return Err(ErrorUsb::nuevo(
                format!("el puerto {} no quedó habilitado tras el reinicio (estado {:#06x})", puerto, e.estado),
                Causa::Plazo,
            ));
        }
        let v = if ss {
            if (e.estado >> 10) & 7 == 0 { velocidad::SUPER } else { velocidad::SUPER_PLUS }
        } else if e.estado & (1 << 10) != 0 {
            velocidad::ALTA
        } else if e.estado & (1 << 9) != 0 {
            velocidad::BAJA
        } else {
            velocidad::PLENA
        };
        pausa_ms(20);
        let tt = if v == velocidad::BAJA || v == velocidad::PLENA {
            if velocidad_hub == velocidad::ALTA { Some((ranura, puerto)) } else { tt_hub }
        } else {
            None
        };
        let ruta = ruta_hub | (u32::from(puerto.min(15)) << (4 * (u32::from(nivel_hub) - 1)));
        let origen = Origen {
            puerto_raiz,
            ruta,
            velocidad_raw: velocidad_xhci(v),
            velocidad: v,
            padre: Some(ranura),
            puerto_padre: puerto,
            tt,
            nivel: nivel_hub + 1,
            tipo_ranura: self.tipo_ranura_de(puerto_raiz),
        };
        crate::nota!(
            "{} ranura {}: puerto {} habilitado a {} (ruta {:#x})",
            self.nombre,
            ranura,
            puerto,
            usb::nombre_velocidad(v),
            ruta
        );
        let hijo = self.enumerar(origen)?;
        if let Some(h) = self
            .ranuras
            .get_mut(usize::from(ranura))
            .and_then(|d| d.as_mut())
            .and_then(|d| d.hub.as_mut())
        {
            if let Some(sitio) = h.hijos.get_mut(usize::from(puerto) - 1) {
                *sitio = Some(hijo);
            }
        }
        Ok(())
    }
}
