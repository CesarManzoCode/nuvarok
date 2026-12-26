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
use controlador::buses::usb::Velocidad;
use controlador::familias::usb::{DatosConcentrador, VelocidadEnlace};

use super::enumeracion::Lugar;
use super::particulares::reinicio_lento;
use super::{Controlador, nombre_velocidad, pausa_ms};
use crate::clases::Completada;
use crate::descriptores::{ConfiguracionUsb, SolicitudControl, TipoTransferencia, solicitud, tipo, tipo_solicitud};
use crate::error::{Causa, ErrorUsb, R};

/// `CLEAR_TT_BUFFER` (USB 2.0, 11.24.2.3).
pub const LIMPIAR_BUFER_TT: u8 = 8;
/// Concentradores en fila como mucho (USB 2.0, 4.1.1).
const MAX_NIVEL: u8 = 6;

/// Solicitudes de clase de concentrador y selectores de característica.
mod hub_sol {
    pub const OBTENER_ESTADO: u8 = 0;
    pub const BORRAR: u8 = 1;
    pub const FIJAR: u8 = 3;
    pub const PUERTO_SUSPENSION: u16 = 2;
    pub const PUERTO_REINICIO: u16 = 4;
    pub const PUERTO_ENLACE: u16 = 5;
    pub const PUERTO_ENERGIA: u16 = 8;
    pub const C_PUERTO_CONEXION: u16 = 16;
    pub const C_PUERTO_HABILITADO: u16 = 17;
    pub const C_PUERTO_SUSPENSION: u16 = 18;
    pub const C_PUERTO_SOBRECORRIENTE: u16 = 19;
    pub const C_PUERTO_REINICIO: u16 = 20;
    pub const C_PUERTO_ENLACE: u16 = 25;
    pub const C_PUERTO_CONFIGURACION: u16 = 26;
    pub const PUERTO_REINICIO_BH: u16 = 28;
    pub const C_PUERTO_REINICIO_BH: u16 = 29;
    pub const C_CONCENTRADOR_ENERGIA_LOCAL: u16 = 0;
    pub const C_CONCENTRADOR_SOBRECORRIENTE: u16 = 1;
}

/// Bits de cambio de un puerto que se miran sueltos.
const CAMBIO_CONEXION: u16 = 1 << 0;
const CAMBIO_HABILITADO: u16 = 1 << 1;
const CAMBIO_SOBRECORRIENTE: u16 = 1 << 3;
const CAMBIO_REINICIO: u16 = 1 << 4;
/// En USB 3, el del reinicio en caliente.
const CAMBIO_REINICIO_BH: u16 = 1 << 5;

/// Estados del enlace de un puerto USB 3 (bits 5..=8 de su estado).
const ENLACE_U0: u16 = 0;
const ENLACE_U3: u16 = 3;
const ENLACE_INACTIVO: u16 = 6;
const ENLACE_CUMPLIMIENTO: u16 = 10;

/// Estado de un concentrador.
#[derive(Debug)]
pub struct Hub {
    pub n_puertos: u8,
    /// Concentrador SuperSpeed.
    pub ss: bool,
    /// Endpoint de interrupción de cambios de estado.
    pub ep_direccion: u8,
    /// Tiempo de pensar del TT (0..3).
    pub ttt: u8,
    /// Un TT por puerto.
    pub mtt: bool,
    /// Ranura del aparato de cada puerto (índice = puerto - 1).
    pub hijos: Vec<Option<u8>>,
    /// Tiene su propia fuente: cada puerto da 500 mA, y si no, 100.
    pub con_fuente: bool,
    /// Dice la velocidad exacta de sus puertos (USB 3.1): identificador y Mbit/s
    /// por carril.
    velocidades: Vec<(u8, u32)>,
    /// Tarda más en reiniciar un puerto.
    lento: bool,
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
    /// Solo en USB 2.
    fn suspendido(&self) -> bool {
        self.estado & (1 << 2) != 0
    }
    fn sobrecorriente(&self) -> bool {
        self.estado & (1 << 3) != 0
    }
    fn reiniciando(&self) -> bool {
        self.estado & (1 << 4) != 0
    }
    /// Solo en USB 3.
    fn enlace(&self) -> u16 {
        (self.estado >> 5) & 0xf
    }
    fn enlace_caido(&self) -> bool {
        matches!(self.enlace(), ENLACE_INACTIVO | ENLACE_CUMPLIMIENTO)
    }
}

impl Controlador {
    fn pedir_clase(&mut self, ranura: u8, tipo_s: u8, req: u8, valor: u16, indice: u16, max: usize) -> R<Vec<u8>> {
        self.control(ranura, SolicitudControl::nueva(tipo_s, req, valor, indice), &[], max)
    }

    /// `SET_FEATURE` o `CLEAR_FEATURE` de un puerto.
    fn puerto_hub(&mut self, ranura: u8, req: u8, selector: u16, indice: u16) -> R<()> {
        self.pedir_clase(ranura, tipo_solicitud::SALIDA | tipo_solicitud::CLASE | tipo_solicitud::OTRO, req, selector, indice, 0).map(drop)
    }

    fn hub_de(&self, ranura: u8) -> R<&Hub> {
        self.en_ranura(ranura)?.hub.as_ref().ok_or_else(|| ErrorUsb::nuevo("no es un concentrador", Causa::NoSoportado))
    }

    pub(super) fn poner_hijo(&mut self, ranura: u8, puerto: u8, hijo: Option<u8>) {
        if let Ok(d) = self.en_ranura_mut(ranura)
            && let Some(sitio) = d.hub.as_mut().and_then(|h| h.hijos.get_mut(usize::from(puerto).wrapping_sub(1)))
        {
            *sitio = hijo;
        }
    }

    fn hijo_de(&self, ranura: u8, puerto: u8) -> Option<u8> {
        self.hub_de(ranura).ok()?.hijos.get(usize::from(puerto).checked_sub(1)?).copied().flatten()
    }

    /// Deja a un concentrador recién direccionado configurado y atento a sus
    /// puertos (todavía sin recorrerlos; eso lo hace `escanear_hub`).
    pub(super) fn configurar_hub(&mut self, ranura: u8, cfg: &ConfiguracionUsb) -> R<()> {
        let d = self.en_ranura(ranura)?;
        let (v, nivel, desc) = (d.enlace.velocidad, d.nivel, d.desc);
        let ss = v >= Velocidad::Super;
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
        self.abrir(ranura, &[], &[ep.punto(v)])?;
        self.fijar_configuracion(ranura, cfg)?;
        // 3. Los SuperSpeed piden su profundidad en el árbol.
        if ss {
            self.pedir_clase(
                ranura,
                tipo_solicitud::SALIDA | tipo_solicitud::CLASE | tipo_solicitud::DISPOSITIVO,
                solicitud::FIJAR_PROFUNDIDAD,
                u16::from(nivel.saturating_sub(1)),
                0,
                0,
            )
            .map_err(|e| e.en("SET_HUB_DEPTH"))?;
        }
        // Un TT por puerto: alterna 1 de la interfaz 0 en los de alta velocidad con protocolo 2.
        let mut mtt = false;
        if v == Velocidad::Alta && desc.protocolo == 2 && cfg.interfaz(interfaz.numero, 1).is_some() {
            match self.fijar_interfaz(ranura, interfaz.numero, 1) {
                Ok(()) => mtt = true,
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
                largo,
            )
            .map_err(|e| e.en("descriptor del concentrador"))?;
        if d.len() < 7 || d[2] == 0 {
            return Err(ErrorUsb::descriptor(format!("descriptor de concentrador ilegible: {:02x?}", d)));
        }
        // La ruta de USB 3 no llega a más de 15 puertos por concentrador.
        let n_puertos = if ss { d[2].min(15) } else { d[2] };
        let caracteristicas = u16::from_le_bytes([d[3], d[4]]);
        let ttt = ((caracteristicas >> 5) & 3) as u8;
        let espera_energia_ms = u64::from(d[5]) * 2;
        // Los que cuelgan de su corriente tienen cinco veces menos para repartir.
        let con_fuente = match self.pedir_clase(ranura, tipo_solicitud::ENTRADA, solicitud::OBTENER_ESTADO, 0, 0, 2) {
            Ok(b) => b.first().is_some_and(|b| b & 1 != 0),
            Err(e) => {
                crate::nota!("{} ranura {}: GET_STATUS del concentrador: {}", self.nombre, ranura, e);
                cfg.atributos & 0x40 != 0
            }
        };
        let velocidades = if ss && desc.bcd_usb >= 0x0310 { self.leer_bos(ranura).velocidades } else { Vec::new() };
        self.en_ranura_mut(ranura)?.hub = Some(Hub {
            n_puertos,
            ss,
            ep_direccion: ep.direccion,
            ttt,
            mtt,
            hijos: (0..n_puertos).map(|_| None).collect(),
            con_fuente,
            velocidades,
            lento: reinicio_lento(desc.fabricante, desc.producto),
        });
        // 5. El anfitrión lo toma como concentrador.
        let datos = DatosConcentrador { puertos: n_puertos, tt_multiple: mtt, pensar: ttt };
        self.anfitrion.fijar_concentrador(ranura, &datos).map_err(|f| self.de("anotarlo como concentrador", f))?;
        crate::nota!(
            "{} ranura {}: concentrador {} de {} puertos (características {:#06x}, TT {}, {}, energía estable en {} ms)",
            self.nombre,
            ranura,
            if ss { "SuperSpeed" } else { "USB 2" },
            n_puertos,
            caracteristicas,
            if mtt { "múltiple" } else { "único" },
            if con_fuente { "con fuente propia" } else { "sin fuente propia" },
            espera_energia_ms
        );
        // 6. Se arma la lectura de cambios y se da energía a los puertos.
        let bitmap = (usize::from(n_puertos) + 8) / 8;
        self.armar_periodica(ranura, ep.direccion, bitmap.min(usize::from(ep.tamano_paquete()).max(1)), 1)?;
        for p in 1..=u16::from(n_puertos) {
            if let Err(e) = self.puerto_hub(ranura, hub_sol::FIJAR, hub_sol::PUERTO_ENERGIA, p) {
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
    pub(super) fn escanear_hub(&mut self, ranura: u8) {
        let n = self.hub_de(ranura).map_or(0, |h| h.n_puertos);
        for p in 1..=n {
            if self.muerto.is_some() || self.hub_de(ranura).is_err() {
                return;
            }
            self.atender_puerto_hub(ranura, p);
        }
    }

    /// Llegó el mapa de cambios de un concentrador.
    pub(super) fn hub_cambio(&mut self, ranura: u8, c: &Completada) {
        if !c.bien() {
            return;
        }
        let Ok(n) = self.hub_de(ranura).map(|h| h.n_puertos) else { return };
        let bit = |i: usize| c.datos.get(i / 8).is_some_and(|b| b & (1 << (i % 8)) != 0);
        if bit(0) {
            self.cambio_concentrador(ranura);
        }
        for p in 1..=n {
            if bit(usize::from(p)) {
                if self.muerto.is_some() || self.hub_de(ranura).is_err() {
                    return;
                }
                self.atender_puerto_hub(ranura, p);
            }
        }
    }

    /// Cambio en el propio concentrador (energía local, sobrecorriente): se
    /// anota y se borra; si terminó la sobrecorriente, sus puertos vuelven a
    /// tener corriente.
    fn cambio_concentrador(&mut self, ranura: u8) {
        match self.pedir_clase(
            ranura,
            tipo_solicitud::ENTRADA | tipo_solicitud::CLASE | tipo_solicitud::DISPOSITIVO,
            hub_sol::OBTENER_ESTADO,
            0,
            0,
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
                            0,
                        );
                    }
                }
                if cambios & 1 != 0
                    && let Ok(d) = self.en_ranura_mut(ranura)
                    && let Some(h) = d.hub.as_mut()
                {
                    // El bit dice que la fuente local falta.
                    h.con_fuente = b[0] & 1 == 0;
                }
                if cambios & 2 != 0 {
                    let hay = b[0] & 2 != 0;
                    crate::error!("{} ranura {}: {} en el concentrador", self.nombre, ranura, if hay { "sobrecorriente" } else { "terminó la sobrecorriente" });
                    for p in 1..=self.hub_de(ranura).map_or(0, |h| h.n_puertos) {
                        if !hay && let Err(e) = self.puerto_hub(ranura, hub_sol::FIJAR, hub_sol::PUERTO_ENERGIA, u16::from(p)) {
                            crate::nota!("{} ranura {}: energía del puerto {}: {}", self.nombre, ranura, p, e);
                        }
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
                self.puerto_hub(ranura, hub_sol::BORRAR, selector, u16::from(puerto))?;
            }
        }
        Ok(())
    }

    /// Mira un puerto de un concentrador y hace lo que falte: quitar lo que
    /// se fue, enumerar lo que llegó.
    fn atender_puerto_hub(&mut self, ranura: u8, puerto: u8) {
        if let Err(e) = self.atender_puerto_hub_r(ranura, puerto) {
            if e.es_desconexion() {
                crate::nota!("{} ranura {}: puerto {}: {}", self.nombre, ranura, puerto, e);
            } else {
                crate::error!("{} ranura {}: puerto {} del concentrador: {}", self.nombre, ranura, puerto, e);
            }
        }
    }

    fn atender_puerto_hub_r(&mut self, ranura: u8, puerto: u8) -> R<()> {
        let ss = self.hub_de(ranura)?.ss;
        let e = self.estado_puerto(ranura, puerto)?;
        self.borrar_cambios_hub(ranura, puerto, ss, e.cambios)?;
        if e.cambios & CAMBIO_SOBRECORRIENTE != 0 {
            crate::error!(
                "{} ranura {}: puerto {}: {}",
                self.nombre,
                ranura,
                puerto,
                if e.sobrecorriente() { "sobrecorriente: lo conectado pide más de lo que da" } else { "terminó la sobrecorriente" }
            );
            if !e.sobrecorriente() {
                self.puerto_hub(ranura, hub_sol::FIJAR, hub_sol::PUERTO_ENERGIA, u16::from(puerto))?;
            }
        }
        if let Some(h) = self.hijo_de(ranura, puerto) {
            // El concentrador lo deshabilitó, o cayó su enlace: sigue ahí, pero ya no contesta.
            let caido = if ss { e.enlace_caido() } else { e.cambios & CAMBIO_HABILITADO != 0 && !e.habilitado() };
            if e.conectado() && e.cambios & CAMBIO_CONEXION == 0 && !caido {
                let despierto = if ss { e.enlace() == ENLACE_U0 } else { !e.suspendido() };
                if despierto && self.en_ranura(h).is_ok_and(|d| d.dormido) {
                    self.despertar_aparato(h);
                }
                return Ok(());
            }
            crate::nota!(
                "{} ranura {}: puerto {}: {} el aparato de la ranura {}",
                self.nombre,
                ranura,
                puerto,
                if caido && e.conectado() { "perdió su enlace" } else { "se retiró" },
                h
            );
            self.quitar_dispositivo(h, true);
        }
        if !e.conectado() {
            return Ok(());
        }
        if self.en_ranura(ranura)?.nivel >= MAX_NIVEL {
            return Err(ErrorUsb::nuevo("el árbol de concentradores es demasiado profundo (máximo 5)", Causa::NoSoportado));
        }
        self.conectar(Lugar { padre: Some(ranura), puerto });
        Ok(())
    }

    pub(super) fn hub_conectado(&mut self, ranura: u8, puerto: u8) -> bool {
        self.estado_puerto(ranura, puerto).is_ok_and(|e| e.conectado())
    }

    /// Reinicia el puerto y mide la velocidad de lo que hay.
    pub(super) fn reiniciar_puerto_hub(&mut self, ranura: u8, puerto: u8, asentar: bool) -> R<VelocidadEnlace> {
        let h = self.hub_de(ranura)?;
        let (ss, lento) = (h.ss, h.lento);
        let vacio = || ErrorUsb::nuevo(format!("puerto {}", puerto), Causa::Desconectado);
        if asentar {
            // Que la conexión se asiente.
            pausa_ms(100);
        }
        let e = self.estado_puerto(ranura, puerto)?;
        self.borrar_cambios_hub(ranura, puerto, ss, e.cambios)?;
        if !e.conectado() && !(ss && e.enlace_caido()) {
            return Err(vacio());
        }
        // Un enlace de SuperSpeed caído solo vuelve con un reinicio en caliente.
        let en_caliente = ss && e.enlace_caido();
        let (selector, listo) =
            if en_caliente { (hub_sol::PUERTO_REINICIO_BH, CAMBIO_REINICIO_BH) } else { (hub_sol::PUERTO_REINICIO, CAMBIO_REINICIO) };
        self.puerto_hub(ranura, hub_sol::FIJAR, selector, u16::from(puerto))?;
        let limite = Instante::ahora().mas(Duracion::desde_ms(1000));
        let e = loop {
            pausa_ms(20);
            let e = self.estado_puerto(ranura, puerto)?;
            if e.cambios & listo != 0 && !e.reiniciando() {
                break e;
            }
            if !e.conectado() && !en_caliente {
                return Err(vacio());
            }
            if limite.vencido() {
                return Err(ErrorUsb::plazo(format!("reinicio del puerto {} (estado {:#06x}, cambios {:#06x})", puerto, e.estado, e.cambios)));
            }
        };
        self.borrar_cambios_hub(ranura, puerto, ss, e.cambios)?;
        if !e.conectado() {
            return Err(vacio());
        }
        if !e.habilitado() {
            return Err(ErrorUsb::nuevo(
                format!("el puerto {} no quedó habilitado tras el reinicio (estado {:#06x})", puerto, e.estado),
                Causa::Plazo,
            ));
        }
        let enlace = if ss { self.velocidad_super(ranura, puerto, &e) } else { VelocidadEnlace::de(match (e.estado >> 9) & 3 {
            0 => Velocidad::Completa,
            1 => Velocidad::Baja,
            _ => Velocidad::Alta,
        }) };
        pausa_ms(if lento { 120 } else { 20 });
        crate::nota!("{} ranura {}: puerto {} habilitado a {}", self.nombre, ranura, puerto, nombre_velocidad(enlace.velocidad));
        Ok(enlace)
    }

    /// La velocidad de un puerto USB 3: los concentradores de USB 3.1 la dicen en
    /// su estado extendido, con un identificador que explica su BOS.
    fn velocidad_super(&mut self, ranura: u8, puerto: u8, e: &EstadoPuerto) -> VelocidadEnlace {
        let simple = VelocidadEnlace::de(if (e.estado >> 10) & 7 == 0 { Velocidad::Super } else { Velocidad::SuperPlus });
        let velocidades = self.hub_de(ranura).map(|h| h.velocidades.clone()).unwrap_or_default();
        if velocidades.is_empty() {
            return simple;
        }
        let tipo_s = tipo_solicitud::ENTRADA | tipo_solicitud::CLASE | tipo_solicitud::OTRO;
        match self.pedir_clase(ranura, tipo_s, hub_sol::OBTENER_ESTADO, 2, u16::from(puerto), 8) {
            Ok(b) if b.len() >= 8 => {
                let id = b[4] & 0xf;
                let carriles = (b[5] & 0xf) + 1;
                let Some(&(_, por_carril)) = velocidades.iter().find(|v| v.0 == id) else { return simple };
                let mbps = por_carril.saturating_mul(u32::from(carriles));
                let velocidad = if mbps > 5_000 { Velocidad::SuperPlus } else { Velocidad::Super };
                VelocidadEnlace { velocidad, mbps, carriles, identificador: 0 }
            }
            Ok(_) => simple,
            Err(e) => {
                crate::nota!("{} ranura {}: puerto {}: estado extendido: {}", self.nombre, ranura, puerto, e);
                simple
            }
        }
    }

    // --- Suspensión --------------------------------------------------------------------

    /// Suspende un puerto de concentrador (en USB 3, a U3).
    pub(super) fn dormir_puerto_hub(&mut self, ranura: u8, puerto: u8) -> R<()> {
        let p = u16::from(puerto);
        if self.hub_de(ranura)?.ss {
            // El estado pedido va en el byte alto del índice.
            self.puerto_hub(ranura, hub_sol::FIJAR, hub_sol::PUERTO_ENLACE, p | ENLACE_U3 << 8)?;
        } else {
            self.puerto_hub(ranura, hub_sol::FIJAR, hub_sol::PUERTO_SUSPENSION, p)?;
        }
        pausa_ms(10);
        Ok(())
    }

    /// Lo reanuda y espera a que el concentrador diga que terminó.
    pub(super) fn reanudar_puerto_hub(&mut self, ranura: u8, puerto: u8) -> R<()> {
        let ss = self.hub_de(ranura)?.ss;
        let p = u16::from(puerto);
        let listo = |e: &EstadoPuerto| if ss { e.enlace() == ENLACE_U0 } else { !e.suspendido() };
        if !listo(&self.estado_puerto(ranura, puerto)?) {
            if ss {
                self.puerto_hub(ranura, hub_sol::FIJAR, hub_sol::PUERTO_ENLACE, p | ENLACE_U0 << 8)?;
            } else {
                self.puerto_hub(ranura, hub_sol::BORRAR, hub_sol::PUERTO_SUSPENSION, p)?;
            }
        }
        let limite = Instante::ahora().mas(Duracion::desde_ms(300));
        loop {
            let e = self.estado_puerto(ranura, puerto)?;
            if !e.conectado() {
                return Err(ErrorUsb::nuevo(format!("puerto {}", puerto), Causa::Desconectado));
            }
            if listo(&e) {
                self.borrar_cambios_hub(ranura, puerto, ss, e.cambios)?;
                break;
            }
            if limite.vencido() {
                return Err(ErrorUsb::plazo(format!("reanudar el puerto {} (estado {:#06x})", puerto, e.estado)));
            }
            pausa_ms(10);
        }
        // Lo que tarda el aparato en atender tras reanudar (USB 2.0, 7.1.7.7).
        pausa_ms(10);
        Ok(())
    }
}
