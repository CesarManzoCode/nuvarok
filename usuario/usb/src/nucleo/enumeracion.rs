//! Enumeración: de un puerto con algo conectado a un aparato con sus clases en
//! marcha y lo demás publicado; y la retirada (con todo lo que cuelga de él).

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::usb::Velocidad;
use controlador::familias::usb::{Conexion, Enlace, NuevoAparato, PuntoNuevo, Tt, VelocidadEnlace, cambio};

use super::particulares::Particular;
use super::{Controlador, Dispositivo, ManejadorActivo, codigo_velocidad, nombre_velocidad, pausa_ms};
use crate::clases::{InfoDispositivo, Reclamo};
use crate::descriptores::{
    self as desc, Bos, ConfiguracionUsb, DescAparato, InterfazUsb, SolicitudControl, TipoTransferencia, solicitud, tipo, tipo_solicitud,
};
use crate::error::{Causa, ErrorUsb, R};

/// Intentos de enumerar lo que hay en un puerto.
const INTENTOS: u32 = 4;
/// Desde este intento se lee el descriptor antes de dar la dirección y se
/// reinicia el puerto otra vez, que es como lo espera algún aparato.
const PRIMERO_LEYENDO_ANTES: u32 = 3;
/// Configuraciones que se leen como mucho.
const MAX_CONFIGURACIONES: u8 = 8;

/// Dónde está enchufado un aparato: un puerto raíz o el de un concentrador.
#[derive(Clone, Copy, Debug)]
pub struct Lugar {
    /// La ranura del concentrador.
    pub padre: Option<u8>,
    pub puerto: u8,
}

/// Lo que hay en un puerto recién habilitado.
#[derive(Clone, Copy, Debug)]
struct Llegado {
    lugar: Lugar,
    puerto_raiz: u8,
    ruta: u32,
    enlace: VelocidadEnlace,
    tt: Option<Tt>,
    /// 1 si cuelga de un puerto raíz.
    nivel: u8,
}

/// Lo que un aparato dice de sí mismo por el endpoint 0.
fn paquete_cero(descriptor: &[u8], v: Velocidad) -> R<u16> {
    let dicho = descriptor.get(7).copied().unwrap_or(0);
    if v >= Velocidad::Super {
        if !(9..=15).contains(&dicho) {
            return Err(ErrorUsb::descriptor(format!("bMaxPacketSize0 = {} en un aparato SuperSpeed", dicho)));
        }
        let bytes = 1u16 << dicho;
        return if bytes <= 512 { Ok(bytes) } else { Err(ErrorUsb::descriptor(format!("tamaño de paquete del endpoint 0 inválido: {}", bytes))) };
    }
    if dicho == 0 {
        return Err(ErrorUsb::descriptor("tamaño de paquete del endpoint 0 inválido: 0"));
    }
    Ok(u16::from(dicho))
}

impl Controlador {
    // --- Puertos raíz ------------------------------------------------------------------

    /// Algo cambió en un puerto raíz.
    pub(super) fn atender_puerto_raiz(&mut self, numero: u8) {
        let Some(posicion) = self.puertos.iter().position(|p| p.info.numero == numero) else { return };
        let e = match self.anfitrion.estado_puerto(numero) {
            Ok(e) => e,
            Err(f) => {
                crate::error!("{}: puerto {}: {}", self.nombre, numero, f);
                return;
            }
        };
        if e.cambios != 0
            && let Err(f) = self.anfitrion.borrar_cambios(numero, e.cambios)
        {
            crate::nota!("{}: puerto {}: borrar sus cambios: {}", self.nombre, numero, f);
        }
        if e.cambios & cambio::SOBRECORRIENTE != 0 {
            crate::error!(
                "{}: puerto {}: {}",
                self.nombre,
                numero,
                if e.sobrecorriente { "sobrecorriente: lo conectado pide más de lo que da" } else { "terminó la sobrecorriente" }
            );
            if !e.sobrecorriente && !e.energia && self.puertos[posicion].info.con_energia {
                match self.anfitrion.energia_puerto(numero, true) {
                    // Si algo sigue ahí, llega como una conexión.
                    Ok(()) => {}
                    Err(f) => crate::error!("{}: puerto {}: volver a darle corriente: {}", self.nombre, numero, f),
                }
            }
        }
        if let Some(ranura) = self.puertos[posicion].dispositivo {
            // El bus lo deshabilitó, o el enlace de SuperSpeed cayó: el aparato
            // sigue ahí, pero ya no contesta.
            let caido = (e.cambios & cambio::HABILITADO != 0 && !e.habilitado)
                || (self.puertos[posicion].info.usb3 && matches!(e.enlace, Enlace::Inactivo | Enlace::Cumplimiento));
            if e.conectado && e.cambios & cambio::CONEXION == 0 && !caido {
                if e.enlace == Enlace::Reanudando || self.en_ranura(ranura).is_ok_and(|d| d.dormido && e.enlace == Enlace::U0) {
                    self.despertar_aparato(ranura);
                }
                return;
            }
            crate::nota!(
                "{}: puerto {}: {} el aparato de la ranura {}",
                self.nombre,
                numero,
                if caido && e.conectado { "perdió su enlace" } else { "se retiró" },
                ranura
            );
            self.quitar_dispositivo(ranura, true);
        }
        if e.conectado {
            self.conectar(Lugar { padre: None, puerto: numero });
        }
    }

    // --- Conectar ----------------------------------------------------------------------

    /// Reinicia el puerto y enumera lo que hay, con sus reintentos.
    pub(super) fn conectar(&mut self, lugar: Lugar) {
        let donde = match lugar.padre {
            None => format!("{}: puerto {}", self.nombre, lugar.puerto),
            Some(r) => format!("{} ranura {}: puerto {}", self.nombre, r, lugar.puerto),
        };
        for intento in 1..=INTENTOS {
            if self.muerto.is_some() {
                return;
            }
            let fallo = match self.intentar(lugar, intento) {
                Ok(()) => return,
                Err(e) => e,
            };
            if fallo.es_muerte() {
                return;
            }
            // Si se fue el aparato, no hay nada que reintentar.
            if fallo.es_desconexion() && !self.sigue_conectado(lugar) {
                crate::nota!("{}: se fue mientras se lo enumeraba: {}", donde, fallo);
                return;
            }
            crate::error!("{}: intento {} de {}: {}", donde, intento, INTENTOS, fallo);
            pausa_ms(100);
            if !self.sigue_conectado(lugar) {
                return;
            }
        }
        crate::error!("{}: se abandona tras {} intentos", donde, INTENTOS);
    }

    fn sigue_conectado(&mut self, lugar: Lugar) -> bool {
        match lugar.padre {
            None => self.anfitrion.estado_puerto(lugar.puerto).is_ok_and(|e| e.conectado),
            Some(r) => self.hub_conectado(r, lugar.puerto),
        }
    }

    fn intentar(&mut self, lugar: Lugar, intento: u32) -> R<()> {
        let Some(enlace) = self.reiniciar_lugar(lugar, true)? else { return Ok(()) };
        let llegado = match lugar.padre {
            None => Llegado { lugar, puerto_raiz: lugar.puerto, ruta: 0, enlace, tt: None, nivel: 1 },
            Some(r) => self.llegado_a_hub(r, lugar, enlace)?,
        };
        let ranura = self.crear_dispositivo(&llegado).map_err(|e| e.en("crear el aparato"))?;
        if let Err(e) = self.preparar_dispositivo(ranura, &llegado, intento) {
            self.quitar_dispositivo(ranura, false);
            return Err(e);
        }
        Ok(())
    }

    /// Reinicia el puerto; `None` si lo que hay es ahora de otro controlador.
    fn reiniciar_lugar(&mut self, lugar: Lugar, asentar: bool) -> R<Option<VelocidadEnlace>> {
        let Some(hub) = lugar.padre else {
            return match self.anfitrion.conectar_puerto(lugar.puerto, asentar) {
                Ok(Conexion::Lista(v)) => Ok(Some(v)),
                Ok(Conexion::Cedida) => {
                    crate::nota!("{}: puerto {}: cedido al controlador compañero", self.nombre, lugar.puerto);
                    Ok(None)
                }
                Ok(Conexion::Vacio) => Err(ErrorUsb::nuevo(format!("puerto {}", lugar.puerto), Causa::Desconectado)),
                Err(f) => Err(self.de("reiniciar el puerto", f)),
            };
        };
        self.reiniciar_puerto_hub(hub, lugar.puerto, asentar).map(Some)
    }

    /// Completa lo que hereda del concentrador lo que cuelga de él.
    fn llegado_a_hub(&self, hub: u8, lugar: Lugar, enlace: VelocidadEnlace) -> R<Llegado> {
        let d = self.en_ranura(hub)?;
        let h = d.hub.as_ref().ok_or_else(|| ErrorUsb::nuevo("no es un concentrador", Causa::NoSoportado))?;
        let tt = match enlace.velocidad {
            Velocidad::Baja | Velocidad::Completa if d.enlace.velocidad == Velocidad::Alta => {
                Some(Tt { concentrador: hub, puerto: lugar.puerto, multiple: h.mtt, pensar: h.ttt })
            }
            Velocidad::Baja | Velocidad::Completa => d.tt,
            _ => None,
        };
        let ruta = d.ruta | (u32::from(lugar.puerto.min(15)) << (4 * (u32::from(d.nivel) - 1)));
        Ok(Llegado { lugar, puerto_raiz: d.puerto_raiz, ruta, enlace, tt, nivel: d.nivel + 1 })
    }

    fn crear_dispositivo(&mut self, o: &Llegado) -> R<u8> {
        let nuevo = NuevoAparato { puerto_raiz: o.puerto_raiz, ruta: o.ruta, nivel: o.nivel - 1, velocidad: o.enlace, tt: o.tt };
        let ranura = self.anfitrion.agregar(&nuevo).map_err(|f| self.de("agregarlo al controlador", f))?;
        if self.en_ranura(ranura).is_ok() || ranura == 0 {
            return Err(ErrorUsb::descriptor(format!("el controlador dio la ranura {}, que no está libre", ranura)));
        }
        let info = InfoDispositivo {
            id: self.id_de(ranura),
            controlador: self.indice as u8,
            ranura,
            velocidad: codigo_velocidad(o.enlace.velocidad),
            ..InfoDispositivo::default()
        };
        self.ranuras[usize::from(ranura)] = Some(Dispositivo {
            ranura,
            info,
            desc: DescAparato::default(),
            crudo: Vec::new(),
            configuraciones: Vec::new(),
            enlace: o.enlace,
            ruta: o.ruta,
            puerto_raiz: o.puerto_raiz,
            nivel: o.nivel,
            padre: o.lugar.padre,
            puerto_padre: o.lugar.puerto,
            tt: o.tt,
            particular: Particular::default(),
            idioma: None,
            serie: None,
            puntos: BTreeMap::new(),
            config: None,
            alternas: BTreeMap::new(),
            direccionado: false,
            configurado: false,
            manejadores: Vec::new(),
            funciones: Vec::new(),
            hub: None,
            dormido: false,
            con_ahorro: false,
        });
        // Desde aquí el puerto es suyo: si se va a medias, se quita como cualquiera.
        match o.lugar.padre {
            None => {
                if let Some(p) = self.puertos.iter_mut().find(|p| p.info.numero == o.lugar.puerto) {
                    p.dispositivo = Some(ranura);
                }
            }
            Some(h) => self.poner_hijo(h, o.lugar.puerto, Some(ranura)),
        }
        Ok(ranura)
    }

    /// Le da una dirección al aparato, que contesta en la 0.
    fn direccionar(&mut self, ranura: u8) -> R<()> {
        if self.capacidades.asigna_direccion {
            self.anfitrion.direccionar(ranura, 0, false).map_err(|f| self.de("darle dirección", f))?;
        } else {
            // Tras un reinicio conserva la que tenía.
            let actual = self.anfitrion.direccion(ranura);
            let direccion = if actual != 0 { actual } else { self.direccion_libre()? };
            let s = SolicitudControl::nueva(tipo_solicitud::SALIDA, solicitud::FIJAR_DIRECCION, u16::from(direccion), 0);
            let r = self.control(ranura, s, &[], 0).map_err(|e| e.en(&format!("SET_ADDRESS({})", direccion)));
            // El aparato tiene 2 ms para empezar a usarla (USB 2.0, 9.2.6.3).
            pausa_ms(3);
            let r = r.and_then(|_| self.anfitrion.direccionar(ranura, direccion, false).map_err(|f| self.de("anotar su dirección", f)));
            if let Err(e) = r {
                self.soltar_direccion(direccion);
                return Err(e);
            }
        }
        self.en_ranura_mut(ranura)?.direccionado = true;
        pausa_ms(10);
        Ok(())
    }

    fn direccion_libre(&mut self) -> R<u8> {
        let n = self.direcciones.trailing_ones();
        if n > 127 {
            return Err(ErrorUsb::nuevo("el bus ya tiene 127 aparatos", Causa::Recursos));
        }
        self.direcciones |= 1 << n;
        Ok(n as u8)
    }

    fn soltar_direccion(&mut self, direccion: u8) {
        if direccion != 0 && !self.capacidades.asigna_direccion {
            self.direcciones &= !(1u128 << (direccion & 127));
        }
    }

    pub(super) fn pedir_descriptor(&mut self, ranura: u8, tipo_d: u8, indice: u8, idioma: u16, largo: usize) -> R<Vec<u8>> {
        self.control(ranura, SolicitudControl::descriptor(tipo_d, indice, idioma), &[], largo)
    }

    fn poner_paquete_cero(&mut self, ranura: u8, descriptor: &[u8]) -> R<()> {
        let v = self.en_ranura(ranura)?.enlace.velocidad;
        let bytes = paquete_cero(descriptor, v)?;
        self.anfitrion.fijar_paquete_cero(ranura, bytes).map_err(|f| self.de("fijar el paquete del endpoint 0", f))
    }

    /// Lee el descriptor con el aparato todavía en la dirección 0 y reinicia el
    /// puerto otra vez.
    fn leer_antes(&mut self, ranura: u8, lugar: Lugar) -> R<()> {
        if self.capacidades.asigna_direccion {
            self.anfitrion.direccionar(ranura, 0, true).map_err(|f| self.de("abrir su endpoint 0", f))?;
        }
        let leido = self.pedir_descriptor(ranura, tipo::DISPOSITIVO, 0, 0, 64);
        let Some(enlace) = self.reiniciar_lugar(lugar, false)? else {
            return Err(ErrorUsb::nuevo("cambió de controlador al reiniciarlo", Causa::Desconectado));
        };
        self.anfitrion.reiniciado(ranura).map_err(|f| self.de("reiniciar su ranura", f))?;
        if enlace.velocidad != self.en_ranura(ranura)?.enlace.velocidad {
            return Err(ErrorUsb::nuevo(format!("volvió del reinicio a {}", nombre_velocidad(enlace.velocidad)), Causa::Plazo));
        }
        match leido {
            Ok(b) if b.len() >= 8 && b[1] == tipo::DISPOSITIVO => self.poner_paquete_cero(ranura, &b),
            Ok(b) => {
                crate::nota!("{} ranura {}: en la dirección 0 dio {:02x?}", self.nombre, ranura, b);
                Ok(())
            }
            // El reinicio puede haberlo arreglado.
            Err(e) => {
                crate::nota!("{} ranura {}: en la dirección 0: {}", self.nombre, ranura, e);
                Ok(())
            }
        }
    }

    /// El descriptor de aparato entero, tras ajustar el paquete del endpoint 0.
    fn leer_descriptor(&mut self, ranura: u8) -> R<Vec<u8>> {
        // Los primeros 8 bytes dan el tamaño de paquete del endpoint 0.
        let mut ultimo = None;
        let mut primeros = Vec::new();
        for intento in 0..3 {
            match self.pedir_descriptor(ranura, tipo::DISPOSITIVO, 0, 0, 8) {
                Ok(b) if b.len() >= 8 && b[1] == tipo::DISPOSITIVO => {
                    primeros = b;
                    ultimo = None;
                    break;
                }
                Ok(b) => ultimo = Some(ErrorUsb::descriptor(format!("descriptor de aparato de {} bytes: {:02x?}", b.len(), b))),
                Err(e) if e.es_plazo() || e.es_desconexion() || e.es_muerte() => return Err(e.en("descriptor de aparato (8 bytes)")),
                Err(e) => ultimo = Some(e),
            }
            if intento < 2 {
                pausa_ms(30);
            }
        }
        if let Some(e) = ultimo {
            return Err(e.en("descriptor de aparato (8 bytes)"));
        }
        self.poner_paquete_cero(ranura, &primeros)?;
        self.pedir_descriptor(ranura, tipo::DISPOSITIVO, 0, 0, 18).map_err(|e| e.en("descriptor de aparato"))
    }

    fn preparar_dispositivo(&mut self, ranura: u8, o: &Llegado, intento: u32) -> R<()> {
        if intento >= PRIMERO_LEYENDO_ANTES {
            self.leer_antes(ranura, o.lugar)?;
        }
        self.direccionar(ranura)?;
        let completo = self.leer_descriptor(ranura)?;
        let d = DescAparato::leer(&completo)
            .ok_or_else(|| ErrorUsb::descriptor(format!("descriptor de aparato ilegible: {:02x?}", completo)))?;
        let particular = Particular::de(d.fabricante, d.producto);
        {
            let dev = self.en_ranura_mut(ranura)?;
            dev.desc = d;
            dev.crudo = completo;
            dev.particular = particular;
            dev.info.fabricante = d.fabricante;
            dev.info.producto = d.producto;
            dev.info.bcd_usb = d.bcd_usb;
            dev.info.bcd_dispositivo = d.bcd_dispositivo;
            dev.info.clase = d.clase;
            dev.info.subclase = d.subclase;
            dev.info.protocolo = d.protocolo;
        }
        if particular.tarda && intento > 1 {
            pausa_ms(200);
        }
        let configuraciones = self.leer_configuraciones(ranura, d.configuraciones.min(MAX_CONFIGURACIONES), particular)?;
        self.leer_cadenas(ranura, &d);
        self.anotar_llegada(ranura, o, &configuraciones);
        self.en_ranura_mut(ranura)?.configuraciones = configuraciones;
        if d.clase == 9 {
            let Some(c) = self.en_ranura(ranura)?.configuraciones.first().cloned() else {
                return Err(ErrorUsb::descriptor("concentrador sin configuración"));
            };
            self.configurar_hub(ranura, &c).map_err(|e| e.en("concentrador"))?;
        } else {
            self.asignar_clases(ranura)?;
        }
        self.generacion += 1;
        let ev = self.evento_conexion(self.en_ranura(ranura)?, true);
        self.salida.push(ev);
        if d.clase == 9 {
            self.escanear_hub(ranura);
        } else {
            // Un fallo aquí no quita lo que ya atienden las clases.
            self.publicar_funciones(ranura);
        }
        Ok(())
    }

    fn leer_configuraciones(&mut self, ranura: u8, cuantas: u8, particular: Particular) -> R<Vec<ConfiguracionUsb>> {
        let mut configuraciones: Vec<ConfiguracionUsb> = Vec::new();
        let primer_pedido = if particular.configuracion_255 { 255 } else { 9 };
        for i in 0..cuantas {
            let cabecera = match self.pedir_descriptor(ranura, tipo::CONFIGURACION, i, 0, primer_pedido) {
                Ok(b) if b.len() >= 9 => b,
                Ok(b) => {
                    crate::nota!("{} ranura {}: configuración {}: {} bytes en vez de 9", self.nombre, ranura, i, b.len());
                    continue;
                }
                Err(e) => {
                    if e.es_plazo() || e.es_desconexion() || e.es_muerte() {
                        return Err(e.en("descriptor de configuración"));
                    }
                    crate::nota!("{} ranura {}: configuración {}: {}", self.nombre, ranura, i, e);
                    continue;
                }
            };
            let total = usize::from(u16::from_le_bytes([cabecera[2], cabecera[3]])).max(9);
            let todo = self
                .pedir_descriptor(ranura, tipo::CONFIGURACION, i, 0, total)
                .map_err(|e| e.en(&format!("configuración {} completa", i)))?;
            if todo.len() < total {
                crate::nota!("{} ranura {}: configuración {}: {} bytes de {}", self.nombre, ranura, i, todo.len(), total);
            }
            match ConfiguracionUsb::leer(&todo) {
                Some(c) => configuraciones.push(c),
                None => crate::nota!("{} ranura {}: configuración {} ilegible: {:02x?}", self.nombre, ranura, i, todo),
            }
        }
        Ok(configuraciones)
    }

    fn anotar_llegada(&self, ranura: u8, o: &Llegado, configuraciones: &[ConfiguracionUsb]) {
        let Ok(d) = self.en_ranura(ranura) else { return };
        let info = &d.info;
        crate::nota!(
            "{} ranura {}: {:04x}:{:04x} clase {:02x}/{:02x}/{:02x} USB {:x}.{:02x} {} en el puerto raíz {} (ruta {:#x}, nivel {}){}{}",
            self.nombre,
            ranura,
            info.fabricante,
            info.producto,
            info.clase,
            info.subclase,
            info.protocolo,
            info.bcd_usb >> 8,
            info.bcd_usb & 0xff,
            nombre_velocidad(o.enlace.velocidad),
            o.puerto_raiz,
            o.ruta,
            o.nivel,
            if info.cadena_producto.is_empty() { String::new() } else { format!(" «{}»", info.cadena_producto) },
            if info.cadena_fabricante.is_empty() { String::new() } else { format!(" de «{}»", info.cadena_fabricante) },
        );
        for c in configuraciones {
            for i in &c.interfaces {
                crate::nota!(
                    "{} ranura {}: configuración {} interfaz {}.{} clase {:02x}/{:02x}/{:02x} ({}), {} endpoints",
                    self.nombre,
                    ranura,
                    c.valor,
                    i.numero,
                    i.alterna,
                    i.clase,
                    i.subclase,
                    i.protocolo,
                    usb::nombre_clase(i.clase),
                    i.endpoints.len()
                );
            }
        }
    }

    /// Lee las cadenas de producto y fabricante, si las tiene. Un fallo se
    /// anota y se sigue.
    fn leer_cadenas(&mut self, ranura: u8, d: &DescAparato) {
        for (indice, es_producto) in [(d.i_producto, true), (d.i_fabricante, false)] {
            let Some(texto) = self.leer_cadena(ranura, indice) else { return };
            if let Ok(dev) = self.en_ranura_mut(ranura) {
                if es_producto {
                    dev.info.cadena_producto = texto;
                } else {
                    dev.info.cadena_fabricante = texto;
                }
            }
        }
    }

    /// Un texto del aparato; vacío si no lo tiene o no lo da. `None` si dejó de
    /// contestar.
    pub(super) fn leer_cadena(&mut self, ranura: u8, indice: u8) -> Option<String> {
        if indice == 0 {
            return Some(String::new());
        }
        let d = self.en_ranura(ranura).ok()?;
        let (sabido, largo) = (d.idioma, if d.particular.texto_255 { 255 } else { 128 });
        let idioma = match sabido {
            Some(i) => i,
            None => {
                let i = self
                    .pedir_descriptor(ranura, tipo::CADENA, 0, 0, if largo == 255 { 255 } else { 4 })
                    .ok()
                    .filter(|b| b.len() >= 4)
                    .map_or(0x0409, |b| u16::from_le_bytes([b[2], b[3]]));
                self.en_ranura_mut(ranura).ok()?.idioma = Some(i);
                i
            }
        };
        match self.pedir_descriptor(ranura, tipo::CADENA, indice, idioma, largo) {
            Ok(b) => Some(desc::cadena(&b)),
            Err(e) => {
                crate::nota!("{} ranura {}: cadena {}: {}", self.nombre, ranura, indice, e);
                (!e.es_plazo() && !e.es_desconexion() && !e.es_muerte()).then(String::new)
            }
        }
    }

    /// Lo que dice su BOS; vacío si no tiene o no se le puede pedir.
    pub(super) fn leer_bos(&mut self, ranura: u8) -> Bos {
        let Ok(d) = self.en_ranura(ranura) else { return Bos::default() };
        if d.desc.bcd_usb < 0x0201 || d.particular.sin_bos {
            return Bos::default();
        }
        let leido = self.pedir_descriptor(ranura, tipo::BOS, 0, 0, 5).and_then(|b| {
            if b.len() < 5 || b[1] != tipo::BOS {
                return Err(ErrorUsb::descriptor(format!("BOS ilegible: {:02x?}", b)));
            }
            let total = usize::from(u16::from_le_bytes([b[2], b[3]])).max(5);
            self.pedir_descriptor(ranura, tipo::BOS, 0, 0, total)
        });
        match leido {
            Ok(b) => Bos::leer(&b),
            Err(e) => {
                crate::nota!("{} ranura {}: BOS: {}", self.nombre, ranura, e);
                Bos::default()
            }
        }
    }

    // --- Configurar --------------------------------------------------------------------

    /// Los puntos de una alternativa, como los abre el anfitrión.
    pub(super) fn puntos_de(&self, ranura: u8, i: &InterfazUsb) -> Vec<PuntoNuevo> {
        let v = self.en_ranura(ranura).map_or(Velocidad::Completa, |d| d.enlace.velocidad);
        i.endpoints.iter().filter(|e| e.tipo() != TipoTransferencia::Control).map(|e| e.punto(v)).collect()
    }

    pub(super) fn fijar_configuracion(&mut self, ranura: u8, cfg: &ConfiguracionUsb) -> R<()> {
        let s = SolicitudControl::nueva(
            tipo_solicitud::SALIDA | tipo_solicitud::ESTANDAR | tipo_solicitud::DISPOSITIVO,
            solicitud::FIJAR_CONFIGURACION,
            u16::from(cfg.valor),
            0,
        );
        self.control(ranura, s, &[], 0).map_err(|e| e.en(&format!("SET_CONFIGURATION({})", cfg.valor)))?;
        let d = self.en_ranura_mut(ranura)?;
        d.configurado = true;
        d.config = Some(cfg.clone());
        d.alternas.clear();
        Ok(())
    }

    pub(super) fn fijar_interfaz(&mut self, ranura: u8, interfaz: u8, alterna: u8) -> R<()> {
        let s = SolicitudControl::nueva(
            tipo_solicitud::SALIDA | tipo_solicitud::ESTANDAR | tipo_solicitud::INTERFAZ,
            solicitud::FIJAR_INTERFAZ,
            u16::from(alterna),
            u16::from(interfaz),
        );
        self.control(ranura, s, &[], 0).map_err(|e| e.en(&format!("SET_INTERFACE({}, {})", interfaz, alterna)))?;
        let d = self.en_ranura_mut(ranura)?;
        if alterna == 0 {
            d.alternas.remove(&interfaz);
        } else {
            d.alternas.insert(interfaz, alterna);
        }
        Ok(())
    }

    /// Ofrece el aparato a las clases de dentro, y a las que reclaman algo les
    /// abre sus endpoints y las pone a andar. Si ninguna reclama nada, le pone
    /// la configuración que convenga para publicarlo.
    fn asignar_clases(&mut self, ranura: u8) -> R<()> {
        let d = self.en_ranura(ranura)?;
        let (info, configuraciones) = (d.info.clone(), d.configuraciones.clone());
        let mut elegido: Option<(usize, Vec<(usize, Reclamo)>)> = None;
        for (ci, cfg) in configuraciones.iter().enumerate() {
            let mut reclamos: Vec<(usize, Reclamo)> = Vec::new();
            let mut usadas: Vec<u8> = Vec::new();
            for (k, clase) in self.clases.iter().enumerate() {
                for r in clase.reconocer(&info, cfg) {
                    if r.interfaces.iter().any(|(n, _)| usadas.contains(n)) {
                        continue;
                    }
                    usadas.extend(r.interfaces.iter().map(|(n, _)| *n));
                    reclamos.push((k, r));
                }
            }
            if !reclamos.is_empty() {
                elegido = Some((ci, reclamos));
                break;
            }
        }
        let mut manejadores = Vec::new();
        let ci = elegido.as_ref().map(|e| e.0);
        for (k, r) in elegido.iter().flat_map(|e| &e.1) {
            let Some(cfg) = ci.and_then(|i| configuraciones.get(i)) else { break };
            match self.clases[*k].crear(&info, cfg, r) {
                Ok(m) => manejadores.push((m, r.clone())),
                Err(e) => {
                    crate::error!("{} ranura {}: la clase {} no pudo atender {:?}: {}", self.nombre, ranura, self.clases[*k].nombre(), r.interfaces, e)
                }
            }
        }
        if manejadores.is_empty() {
            let Some(cfg) = self.mejor_configuracion(ranura, &configuraciones) else {
                crate::nota!("{} ranura {}: sin ninguna configuración que se pueda leer; queda direccionado y sin configurar", self.nombre, ranura);
                return Ok(());
            };
            return self.fijar_configuracion(ranura, cfg);
        }
        let Some(cfg) = ci.and_then(|i| configuraciones.get(i)) else { return Ok(()) };
        let mut puntos: Vec<PuntoNuevo> = Vec::new();
        for &(n, alt) in manejadores.iter().flat_map(|(_, r)| &r.interfaces) {
            for p in cfg.interfaz(n, alt).map(|i| self.puntos_de(ranura, i)).unwrap_or_default() {
                if !puntos.iter().any(|q| q.punto.direccion == p.punto.direccion) {
                    puntos.push(p);
                }
            }
        }
        self.abrir(ranura, &[], &puntos)?;
        self.fijar_configuracion(ranura, cfg)?;
        for &(n, alt) in manejadores.iter().flat_map(|(_, r)| &r.interfaces) {
            if alt != 0 {
                self.fijar_interfaz(ranura, n, alt)?;
            }
        }
        let cuantos = manejadores.len();
        let dev = self.en_ranura_mut(ranura)?;
        for (m, r) in manejadores {
            let endpoints = r
                .interfaces
                .iter()
                .filter_map(|&(n, alt)| cfg.interfaz(n, alt))
                .flat_map(|i| i.endpoints.iter().filter(|e| e.tipo() != TipoTransferencia::Control).map(|e| e.direccion))
                .collect();
            let interfaces = r.interfaces.iter().map(|(n, _)| *n).collect();
            dev.manejadores.push(ManejadorActivo { nombre: m.nombre(), objeto: Some(m), endpoints, interfaces });
        }
        let mut fallidos: Vec<usize> = Vec::new();
        for idx in 0..cuantos {
            let mut resultado: Option<R<()>> = None;
            let mut nombre = String::new();
            self.llamar_manejador(ranura, idx, |obj, ctx| {
                resultado = Some(obj.iniciar(ctx));
                nombre = obj.nombre();
            });
            match resultado {
                Some(Ok(())) => {
                    crate::nota!("{} ranura {}: atendido por {}", self.nombre, ranura, nombre);
                    if let Some(m) = self.en_ranura_mut(ranura)?.manejadores.get_mut(idx) {
                        m.nombre = nombre;
                    }
                }
                Some(Err(e)) => {
                    crate::error!("{} ranura {}: {} no pudo arrancar: {}", self.nombre, ranura, nombre, e);
                    fallidos.push(idx);
                }
                None => fallidos.push(idx),
            }
        }
        for idx in fallidos.into_iter().rev() {
            let m = self.en_ranura_mut(ranura)?.manejadores.remove(idx);
            // Sus interfaces se publican: quien las tome abre sus endpoints.
            if let Err(e) = self.abrir(ranura, &m.endpoints, &[]) {
                crate::nota!("{} ranura {}: cerrar los endpoints de {}: {}", self.nombre, ranura, m.nombre, e);
            }
        }
        Ok(())
    }

    /// La configuración que se pone cuando ninguna clase de dentro reclama nada:
    /// de las que caben en la corriente del puerto, la primera que empieza por
    /// una clase de la norma; si no hay, la primera.
    fn mejor_configuracion<'c>(&self, ranura: u8, todas: &'c [ConfiguracionUsb]) -> Option<&'c ConfiguracionUsb> {
        let d = self.en_ranura(ranura).ok()?;
        let paso = if d.enlace.velocidad >= Velocidad::Super { 8 } else { 2 };
        let tope = match d.padre {
            Some(h) if self.en_ranura(h).ok()?.hub.as_ref().is_some_and(|h| !h.con_fuente) => 100,
            _ if paso == 8 => 900,
            _ => 500,
        };
        let pide = |c: &ConfiguracionUsb| u32::from(c.potencia) * paso;
        let mut caben = todas.iter().filter(|c| pide(c) <= tope);
        let de_norma = |c: &&ConfiguracionUsb| c.principales().next().is_some_and(|i| i.clase != 0xff);
        let elegida = caben.clone().find(de_norma).or_else(|| caben.next()).or(todas.first())?;
        if pide(elegida) > tope {
            crate::nota!("{} ranura {}: pide {} mA y su puerto da {}", self.nombre, ranura, pide(elegida), tope);
        }
        Some(elegida)
    }

    // --- Reiniciar ---------------------------------------------------------------------

    /// Reinicia el puerto de un aparato y lo deja como estaba, con la misma
    /// configuración, alternativas y endpoints. Si vuelve siendo otro, o no
    /// vuelve, se quita y se enumera lo que haya; el error es de desconexión.
    pub(super) fn reiniciar_aparato(&mut self, ranura: u8) -> R<()> {
        self.quitar_ahorro(ranura);
        let d = self.en_ranura(ranura)?;
        if d.hub.is_some() || !d.manejadores.is_empty() {
            return Err(ErrorUsb::nuevo("reiniciar un aparato que también usa el servicio", Causa::NoSoportado));
        }
        let lugar = Lugar { padre: d.padre, puerto: d.puerto_padre };
        let puntos: Vec<u8> = d.puntos.keys().copied().collect();
        for p in puntos {
            self.cancelar(ranura, p)?;
        }
        self.vaciar(ranura, 0, controlador::familias::usb::Fin::Otro)?;
        let Err(e) = self.volver_a_poner(ranura, lugar) else { return Ok(()) };
        if e.es_muerte() {
            return Err(e);
        }
        crate::nota!("{} ranura {}: no volvió igual de su reinicio: {}", self.nombre, ranura, e);
        self.quitar_dispositivo(ranura, true);
        self.conectar(lugar);
        Err(ErrorUsb::nuevo(format!("no volvió igual de su reinicio ({})", e), Causa::Desconectado))
    }

    fn volver_a_poner(&mut self, ranura: u8, lugar: Lugar) -> R<()> {
        let v = self.reiniciar_lugar(lugar, false)?.map(|e| e.velocidad);
        self.anfitrion.reiniciado(ranura).map_err(|f| self.de("reiniciar su ranura", f))?;
        let dev = self.en_ranura_mut(ranura)?;
        dev.dormido = false;
        let antes = (dev.crudo.clone(), dev.config.clone(), dev.alternas.clone());
        let puntos: Vec<PuntoNuevo> = dev.puntos.values().map(|p| p.nuevo).collect();
        dev.puntos.clear();
        if v != Some(dev.enlace.velocidad) {
            return Err(ErrorUsb::descriptor("volvió a otra velocidad"));
        }
        self.direccionar(ranura)?;
        if self.leer_descriptor(ranura)? != antes.0 {
            return Err(ErrorUsb::descriptor("su descriptor de aparato es otro"));
        }
        let Some(cfg) = antes.1 else { return Ok(()) };
        let mut igual = false;
        for i in 0..self.en_ranura(ranura)?.desc.configuraciones.min(MAX_CONFIGURACIONES) {
            igual |= self.pedir_descriptor(ranura, tipo::CONFIGURACION, i, 0, cfg.crudo.len().max(9))? == cfg.crudo;
        }
        if !igual {
            return Err(ErrorUsb::descriptor("su configuración es otra"));
        }
        self.abrir(ranura, &[], &puntos)?;
        self.fijar_configuracion(ranura, &cfg)?;
        for (n, alt) in antes.2 {
            self.fijar_interfaz(ranura, n, alt)?;
        }
        Ok(())
    }

    // --- Quitar ------------------------------------------------------------------------

    /// Quita un aparato y todo lo que cuelga de él: avisa a sus manejadores y a
    /// sus clientes, y lo olvida el anfitrión.
    pub fn quitar_dispositivo(&mut self, ranura: u8, publicar: bool) {
        let Ok(d) = self.en_ranura(ranura) else { return };
        let hijos: Vec<u8> = d.hub.as_ref().map(|h| h.hijos.iter().flatten().copied().collect()).unwrap_or_default();
        let (padre, puerto) = (d.padre, d.puerto_padre);
        for h in hijos {
            self.quitar_dispositivo(h, publicar);
        }
        let n = self.en_ranura(ranura).map_or(0, |d| d.manejadores.len());
        for i in 0..n {
            self.llamar_manejador(ranura, i, |obj, ctx| obj.desconectado(ctx));
        }
        let clientes = self.retirar_funciones(ranura);
        if publicar && let Ok(d) = self.en_ranura(ranura) {
            let ev = self.evento_conexion(d, false);
            self.salida.push(ev);
        }
        let puntos: Vec<u8> = self.en_ranura(ranura).map(|d| d.puntos.keys().copied().collect()).unwrap_or_default();
        for p in puntos {
            self.soltar_periodica(ranura, p);
        }
        if self.muerto.is_none() {
            let direccion = self.anfitrion.direccion(ranura);
            self.anfitrion.quitar(ranura);
            self.soltar_direccion(direccion);
        }
        // Ahora sí: el controlador ya no toca su memoria.
        drop(clientes);
        let Some(dev) = self.ranuras[usize::from(ranura)].take() else { return };
        self.pendientes.retain(|_, d| {
            !matches!(d, super::Destino::Clase { ranura: r, .. } | super::Destino::Periodica { ranura: r, .. } | super::Destino::Remota { ranura: r, .. } if *r == ranura)
        });
        self.tareas.retain(|t| match t {
            super::Tarea::Puerto(_) => true,
            super::Tarea::Recuperar { ranura: r, .. } | super::Tarea::Entregar { ranura: r, .. } | super::Tarea::Despertar { ranura: r } => *r != ranura,
        });
        match padre {
            Some(h) => self.poner_hijo(h, puerto, None),
            None => {
                for p in self.puertos.iter_mut().filter(|p| p.dispositivo == Some(ranura)) {
                    p.dispositivo = None;
                }
            }
        }
        self.generacion += 1;
        crate::nota!("{}: ranura {} liberada ({:04x}:{:04x})", self.nombre, ranura, dev.info.fabricante, dev.info.producto);
    }
}
