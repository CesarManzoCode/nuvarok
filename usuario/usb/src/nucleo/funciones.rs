//! Las funciones de un aparato que no atiende ninguna clase de dentro: cómo se
//! agrupan sus interfaces, cómo se publican en el administrador para los
//! controladores de aparato, y el ahorro de energía y la suspensión de los
//! aparatos publicados.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use administrador::{AparatoPublicado, BusAparato};
use biblioteca::Canal;
use biblioteca::interfaz::{modo_espera, senales};
use controlador::Identidad;
use controlador::buses::usb::{TipoPunto, Velocidad};
use controlador::familias::usb::Lpm;

use super::remoto::{ClienteRemoto, clave_remota};
use super::{Controlador, Dispositivo};
use crate::descriptores::{ConfiguracionUsb, SolicitudControl, caracteristica, solicitud, tipo_solicitud};
use crate::error::{Causa, ConLugar, ErrorUsb, R};

/// Descriptor de clase de una interfaz (`CS_INTERFACE`), y en CDC el que dice
/// qué interfaces van juntas (CDC 1.2, 5.2.3.2).
const DE_CLASE: u8 = 0x24;
const CDC_UNION: u8 = 0x06;
const CLASE_CDC: u8 = 0x02;

/// Lo más que tarda un controlador en sacar su enlace de U1 y de U2: los topes
/// de su registro de capacidades (xHCI 1.2, 5.3.5).
const SALIDA_U1_US: u16 = 10;
const SALIDA_U2_US: u16 = 2047;
/// Lo que se suma a la latencia de salida: ida y vuelta de un PING con un
/// paquete por delante (USB 3.1, C.1.5.2.4), redondeado hacia arriba.
const PING_US: u16 = 4;
/// Sin tráfico hasta U1 (µs) y hasta U2 (unidades de 256 µs, unos 10 ms).
const ESPERA_U1_US: u8 = 127;
const ESPERA_U2: u8 = 40;

/// Bit de `bmAttributes` de la configuración: sabe pedir que lo despierten.
const SABE_DESPERTAR: u8 = 0x20;

/// Unas interfaces que van juntas y se dan a un solo controlador.
pub struct Funcion {
    /// La primera es la que la identifica.
    pub interfaces: Vec<u8>,
    publicacion: Option<Publicacion>,
    /// Quien la tiene.
    pub(super) cliente: Option<u32>,
    /// Las que tomó de más, como estaban agrupadas, para devolverlas.
    prestadas: Vec<Vec<u8>>,
    /// Pidió suspender el aparato, y si puede despertarlo.
    pub(super) suspendida: Option<bool>,
}

struct Publicacion {
    /// El número que le dio el administrador.
    id: u32,
    /// Por donde llega quien la pide.
    proveedor: Canal,
    clave: u32,
}

impl Funcion {
    fn nueva(interfaces: Vec<u8>) -> Funcion {
        Funcion { interfaces, publicacion: None, cliente: None, prestadas: Vec::new(), suspendida: None }
    }

    pub fn tomada(&self) -> bool {
        self.cliente.is_some()
    }
}

/// Las interfaces libres, agrupadas: las de una asociación, las de una unión de
/// CDC, y las demás cada una por su lado.
fn agrupar(cfg: &ConfiguracionUsb, ocupadas: &[u8]) -> Vec<Vec<u8>> {
    let libres: Vec<u8> = cfg.principales().map(|i| i.numero).filter(|n| !ocupadas.contains(n)).collect();
    let mut grupos: Vec<Vec<u8>> = Vec::new();
    for &(primera, cuantas) in &cfg.asociaciones {
        grupos.push((primera..=u8::MAX).take(usize::from(cuantas)).collect());
    }
    for i in cfg.principales().filter(|i| i.clase == CLASE_CDC) {
        let union = i.extras.iter().find(|d| d.len() >= 5 && d[1] == DE_CLASE && d[2] == CDC_UNION);
        // La primera es la de control; las que siguen, las suyas.
        grupos.extend(union.map(|d| d[3..].to_vec()));
    }
    grupos.extend(libres.iter().map(|n| Vec::from([*n])));
    let mut puestas: Vec<u8> = Vec::new();
    for g in &mut grupos {
        g.retain(|n| {
            let va = libres.contains(n) && !puestas.contains(n);
            if va {
                puestas.push(*n);
            }
            va
        });
    }
    grupos.retain(|g| !g.is_empty());
    grupos
}

/// Cómo se llama en el administrador una interfaz de esa clase.
fn nombre_de(clase: u8, subclase: u8, protocolo: u8) -> &'static str {
    match (clase, subclase, protocolo) {
        (0x01, ..) => "sonido",
        // CDC: Ethernet, NCM y MBIM.
        (0x02, 0x06 | 0x0d | 0x0e, _) => "red",
        (0x02, ..) => "modem",
        (0x03, ..) => "entrada",
        (0x06, ..) => "fotos",
        (0x07, ..) => "impresora",
        (0x08, ..) => "almacen",
        (0x0b, ..) => "tarjetas",
        (0x0e, ..) => "camara",
        (0xe0, 0x01, 0x01) => "bluetooth",
        _ => "usb",
    }
}

/// La interfaz HID de una función y el largo de su descriptor de informes, según
/// su descriptor HID (6.2.1).
fn informes_hid(d: &Dispositivo, interfaces: &[u8]) -> Option<(u8, u16)> {
    let numero = *interfaces.first()?;
    let i = d.config.as_ref()?.interfaz(numero, 0)?;
    if i.clase != 3 {
        return None;
    }
    let hid = i.extras.iter().find(|x| x.get(1) == Some(&0x21))?;
    let largo = u16::from_le_bytes([*hid.get(7)?, *hid.get(8)?]);
    (hid.get(6) == Some(&0x22) && (1..=4096).contains(&largo)).then_some((numero, largo))
}

impl Controlador {
    /// El lugar de un aparato, igual entre arranques: los puertos por los que se
    /// llega a él.
    fn camino(&self, d: &Dispositivo) -> String {
        let mut puertos = Vec::from([d.puerto_padre]);
        let mut padre = d.padre;
        while let Some(p) = padre.and_then(|r| self.en_ranura(r).ok()) {
            puertos.push(p.puerto_padre);
            padre = p.padre;
        }
        let texto: Vec<String> = puertos.iter().rev().map(|p| format!("{}", p)).collect();
        format!("{}/{}", self.ruta_pci, texto.join("."))
    }

    pub(super) fn ruta_de(&self, d: &Dispositivo, interfaz: u8) -> String {
        format!("usb:{}:{}.{}", self.camino(d), d.config.as_ref().map_or(0, |c| c.valor), interfaz)
    }

    /// Lo que se le dice al administrador de una función: el único lugar donde
    /// se arma.
    fn para_publicar(&self, d: &Dispositivo, interfaces: &[u8]) -> Option<AparatoPublicado> {
        let numero = *interfaces.first()?;
        let i = d.config.as_ref()?.interfaz(numero, 0)?;
        let clase = |c: u8, s: u8, p: u8| u32::from(c) << 16 | u32::from(s) << 8 | u32::from(p);
        let identidad = Identidad::usb(
            d.info.fabricante,
            d.info.producto,
            d.info.bcd_dispositivo,
            clase(d.info.clase, d.info.subclase, d.info.protocolo),
            clase(i.clase, i.subclase, i.protocolo),
            numero,
        );
        let mut que =
            AparatoPublicado::nuevo(BusAparato::Usb, identidad, &self.ruta_de(d, numero), nombre_de(i.clase, i.subclase, i.protocolo));
        que.padre = self.direccion_pci;
        Some(que)
    }

    /// Publica las interfaces que ninguna clase de dentro atiende.
    pub(super) fn publicar_funciones(&mut self, ranura: u8) {
        let Ok(d) = self.en_ranura(ranura) else { return };
        let Some(cfg) = &d.config else { return };
        let ocupadas: Vec<u8> = d.manejadores.iter().flat_map(|m| &m.interfaces).chain(d.funciones.iter().flat_map(|f| &f.interfaces)).copied().collect();
        let grupos = agrupar(cfg, &ocupadas);
        if grupos.is_empty() {
            return;
        }
        for g in grupos {
            self.publicar_una(ranura, g);
        }
        self.ahorrar(ranura);
    }

    fn publicar_una(&mut self, ranura: u8, interfaces: Vec<u8>) {
        let Ok(d) = self.en_ranura(ranura) else { return };
        let Some(mut que) = self.para_publicar(d, &interfaces) else { return };
        if let Some((interfaz, largo)) = informes_hid(d, &interfaces) {
            // Los usos de un aparato HID solo se saben leyendo su descriptor.
            let s = SolicitudControl::nueva(0x81, 0x06, 0x2200, u16::from(interfaz));
            match self.control(ranura, s, &[], usize::from(largo)) {
                Ok(descriptor) => que.identidad.anotar_hid(&descriptor),
                Err(e) => crate::error!("{} ranura {}: el descriptor de informes de {}: {}", self.nombre, ranura, que.ruta, e),
            }
        }
        let mut f = Funcion::nueva(interfaces);
        match self.publicar_en(&que) {
            Ok(p) => {
                crate::nota!("{} ranura {}: publicada {} ({}), interfaces {:?}", self.nombre, ranura, que.nombre, que.ruta, f.interfaces);
                f.publicacion = Some(p);
            }
            Err(e) => crate::error!("{} ranura {}: publicar {} ({}): {}", self.nombre, ranura, que.nombre, que.ruta, e),
        }
        if let Ok(d) = self.en_ranura_mut(ranura) {
            d.funciones.push(f);
        }
    }

    fn publicar_en(&mut self, que: &AparatoPublicado) -> R<Publicacion> {
        let (proveedor, suyo) = Canal::crear().en("CanalCrear")?;
        let clave = self.numero_remoto();
        let completa = clave_remota(self.indice, clave);
        self.puerto_servicio
            .observar(&proveedor, completa, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)
            .en("ObjetoEsperarAsincrono del canal de una función")?;
        match self.administrador.publicar(que, suyo).en("el administrador") {
            Ok(id) => Ok(Publicacion { id, proveedor, clave }),
            Err(e) => {
                let _ = self.puerto_servicio.cancelar_espera(completa);
                Err(e)
            }
        }
    }

    fn retirar_publicacion(&mut self, p: Publicacion) {
        let _ = self.puerto_servicio.cancelar_espera(clave_remota(self.indice, p.clave));
        if let Err(e) = self.administrador.retirar(p.id) {
            crate::nota!("{}: retirar la función {} del administrador: {} ({:?})", self.nombre, p.id, e.nombre(), e);
        }
    }

    /// El aparato se va: sus funciones se retiran y a sus clientes les termina
    /// todo. Vuelven los clientes: se sueltan cuando el anfitrión ya no toque su
    /// memoria, y ahí ven cerrarse su canal.
    pub(super) fn retirar_funciones(&mut self, ranura: u8) -> Vec<ClienteRemoto> {
        let Ok(d) = self.en_ranura_mut(ranura) else { return Vec::new() };
        let funciones = core::mem::take(&mut d.funciones);
        let mut clientes = Vec::new();
        for f in funciones {
            if let Some(p) = f.publicacion {
                self.retirar_publicacion(p);
            }
            if let Some(n) = f.cliente
                && let Some(mut c) = self.clientes.remove(&n)
            {
                self.dejar_de_mirar(n);
                c.ausente();
                clientes.push(c);
            }
        }
        clientes
    }

    pub(super) fn dejar_de_mirar(&self, numero: u32) {
        let _ = self.puerto_servicio.cancelar_espera(clave_remota(self.indice, numero));
    }

    /// La función que se publicó con esa clave.
    pub(super) fn funcion_de_clave(&self, clave: u32) -> Option<(u8, usize)> {
        self.buscar_funcion(|f| f.publicacion.as_ref().is_some_and(|p| p.clave == clave))
    }

    fn buscar_funcion(&self, cual: impl Fn(&Funcion) -> bool) -> Option<(u8, usize)> {
        self.ranuras.iter().flatten().find_map(|d| d.funciones.iter().position(&cual).map(|i| (d.ranura, i)))
    }

    /// Lee del canal de una función quién la pide, si hay alguien.
    pub(super) fn leer_apertura(&mut self, ranura: u8, indice: usize) -> Option<administrador::Apertura> {
        let f = self.en_ranura_mut(ranura).ok()?.funciones.get_mut(indice)?;
        loop {
            match administrador::Apertura::leer(&f.publicacion.as_ref()?.proveedor) {
                // Una sola a la vez: soltar la otra es negársela.
                Ok(_) if f.cliente.is_some() => {}
                Ok(a) => return Some(a),
                Err(biblioteca::Error::DebeEsperar) => return None,
                Err(biblioteca::Error::ParCerrado) => {
                    // El administrador ya no la tiene.
                    let p = f.publicacion.take()?;
                    self.dejar_de_mirar(p.clave);
                    return None;
                }
                Err(e) => {
                    crate::nota!("{} ranura {}: leer quién pide una función: {} ({:?})", self.nombre, ranura, e.nombre(), e);
                    return None;
                }
            }
        }
    }

    /// Una función que tiene un cliente, por su número.
    pub(super) fn funcion_mut(&mut self, ranura: u8, cliente: u32) -> R<&mut Funcion> {
        self.en_ranura_mut(ranura)?
            .funciones
            .iter_mut()
            .find(|f| f.cliente == Some(cliente))
            .ok_or_else(|| ErrorUsb::nuevo("la función de este cliente", Causa::Desconectado))
    }

    /// Le da a un cliente otra función del mismo aparato que nadie usa.
    pub(super) fn prestar(&mut self, ranura: u8, cliente: u32, interfaz: u8) -> R<()> {
        let d = self.en_ranura_mut(ranura)?;
        let Some(i) = d.funciones.iter().position(|f| f.interfaces.contains(&interfaz)) else {
            return Err(ErrorUsb::nuevo(format!("la interfaz {} no existe o la usa el servicio USB", interfaz), Causa::NoSoportado));
        };
        match d.funciones[i].cliente {
            Some(c) if c == cliente => return Ok(()),
            Some(_) => return Err(ErrorUsb::nuevo(format!("la interfaz {} la usa otro controlador", interfaz), Causa::NoSoportado)),
            None => {}
        }
        let otra = d.funciones.remove(i);
        if let Some(p) = otra.publicacion {
            self.retirar_publicacion(p);
        }
        let f = self.funcion_mut(ranura, cliente)?;
        f.interfaces.extend_from_slice(&otra.interfaces);
        f.prestadas.push(otra.interfaces);
        Ok(())
    }

    /// Un cliente dejó su función: devuelve lo prestado, que se publica otra vez.
    pub(super) fn devolver(&mut self, ranura: u8, cliente: u32) {
        let Ok(f) = self.funcion_mut(ranura, cliente) else { return };
        f.cliente = None;
        f.suspendida = None;
        let prestadas = core::mem::take(&mut f.prestadas);
        f.interfaces.retain(|n| !prestadas.iter().flatten().any(|p| p == n));
        for g in prestadas {
            self.publicar_una(ranura, g);
        }
    }

    /// Cambia de configuración: el aparato entero pasa a ser de este cliente.
    pub(super) fn reconfigurar(&mut self, ranura: u8, cliente: u32, valor: u8) -> R<()> {
        let d = self.en_ranura(ranura)?;
        if !d.manejadores.is_empty() || d.funciones.iter().any(|f| f.cliente.is_some_and(|c| c != cliente)) {
            return Err(ErrorUsb::nuevo("cambiar la configuración de un aparato que también usa otro", Causa::NoSoportado));
        }
        let Some(cfg) = d.configuraciones.iter().find(|c| c.valor == valor).cloned() else {
            return Err(ErrorUsb::nuevo(format!("la configuración {}, que el aparato no tiene", valor), Causa::NoSoportado));
        };
        self.quitar_ahorro(ranura);
        let d = self.en_ranura_mut(ranura)?;
        let cerrar: Vec<u8> = d.puntos.keys().copied().collect();
        let (suya, otras): (Vec<Funcion>, Vec<Funcion>) = core::mem::take(&mut d.funciones).into_iter().partition(|f| f.cliente == Some(cliente));
        d.funciones = suya;
        for p in otras.into_iter().filter_map(|f| f.publicacion) {
            self.retirar_publicacion(p);
        }
        let numeros: Vec<u8> = cfg.principales().map(|i| i.numero).collect();
        let abrir: Vec<_> = cfg.principales().flat_map(|i| self.puntos_de(ranura, i)).collect();
        self.abrir(ranura, &cerrar, &abrir)?;
        self.fijar_configuracion(ranura, &cfg)?;
        let f = self.funcion_mut(ranura, cliente)?;
        f.interfaces = numeros;
        f.prestadas.clear();
        Ok(())
    }

    // --- Ahorro de energía del enlace --------------------------------------------------

    /// Deja que el enlace de un aparato ahorre energía por sí solo: los que
    /// cuelgan de un puerto raíz que lo admite, sin puntos periódicos (la salida
    /// de U2 tarda más que sus intervalos) y que no se sabe que fallen.
    pub(super) fn ahorrar(&mut self, ranura: u8) {
        if let Err(e) = self.poner_ahorro(ranura) {
            crate::nota!("{} ranura {}: ahorro de energía del enlace: {}", self.nombre, ranura, e);
            self.quitar_ahorro(ranura);
        }
    }

    fn poner_ahorro(&mut self, ranura: u8) -> R<()> {
        let d = self.en_ranura(ranura)?;
        let puerto = d.puerto_raiz;
        let Some(info) = self.puertos.iter().map(|p| p.info).find(|p| p.numero == puerto) else { return Ok(()) };
        let super_v = d.enlace.velocidad >= Velocidad::Super;
        let sirve = if super_v { info.u1u2 } else { info.l1 && info.fijo && d.enlace.velocidad == Velocidad::Alta };
        if !sirve || d.padre.is_some() || d.con_ahorro || d.particular.sin_ahorro || !d.manejadores.is_empty() || self.con_periodicos(ranura) {
            return Ok(());
        }
        let bos = self.leer_bos(ranura);
        if !super_v {
            // Solo los que dicen con qué latencia.
            let Some(Some(besl)) = bos.l1 else { return Ok(()) };
            self.en_ranura_mut(ranura)?.con_ahorro = true;
            let lpm = Lpm { l1: Some(besl), ..Lpm::default() };
            return self.anfitrion.ahorro_puerto(puerto, ranura, lpm).map_err(|f| self.de("L1", f));
        }
        let (u1, u2) = (SALIDA_U1_US.max(u16::from(bos.salida_u1)), SALIDA_U2_US.max(bos.salida_u2));
        let Ok(u1_byte) = u8::try_from(u1) else { return Ok(()) };
        // Desde aquí, un fallo lo deshace `quitar_ahorro`.
        self.en_ranura_mut(ranura)?.con_ahorro = true;
        self.anfitrion.fijar_latencia(ranura, u2.saturating_add(PING_US)).map_err(|f| self.de("fijar la latencia", f))?;
        // `SET_SEL`: del sistema y del camino, para U1 y para U2. Sin
        // concentradores en medio son iguales.
        let [a, b] = u2.to_le_bytes();
        let latencias = [u1_byte, u1_byte, a, b, a, b];
        let a_aparato = |s, valor| SolicitudControl::nueva(tipo_solicitud::SALIDA, s, valor, 0);
        self.control(ranura, a_aparato(solicitud::FIJAR_LATENCIAS, 0), &latencias, 0)?;
        self.control(ranura, a_aparato(solicitud::FIJAR_CARACTERISTICA, caracteristica::U1), &[], 0)?;
        self.control(ranura, a_aparato(solicitud::FIJAR_CARACTERISTICA, caracteristica::U2), &[], 0)?;
        let lpm = Lpm { u1_us: ESPERA_U1_US, u2_256us: ESPERA_U2, ..Lpm::default() };
        self.anfitrion.ahorro_puerto(puerto, ranura, lpm).map_err(|f| self.de("U1 y U2", f))
    }

    fn con_periodicos(&self, ranura: u8) -> bool {
        let Ok(d) = self.en_ranura(ranura) else { return false };
        let en_config = |c: &ConfiguracionUsb| {
            c.interfaces.iter().any(|i| {
                self.puntos_de(ranura, i).iter().any(|p| matches!(p.punto.tipo, TipoPunto::Isocrono | TipoPunto::Interrupcion))
            })
        };
        d.config.as_ref().is_some_and(en_config)
    }

    /// Lo deshace: antes de reiniciar, suspender o reconfigurar.
    pub(super) fn quitar_ahorro(&mut self, ranura: u8) {
        let Ok(d) = self.en_ranura_mut(ranura) else { return };
        if !core::mem::take(&mut d.con_ahorro) {
            return;
        }
        let (puerto, super_v) = (d.puerto_raiz, d.enlace.velocidad >= Velocidad::Super);
        if let Err(f) = self.anfitrion.ahorro_puerto(puerto, ranura, Lpm::default()) {
            crate::nota!("{} ranura {}: apagar el ahorro de su puerto: {}", self.nombre, ranura, f);
        }
        if !super_v {
            return;
        }
        for c in [caracteristica::U1, caracteristica::U2] {
            let s = SolicitudControl::nueva(tipo_solicitud::SALIDA, solicitud::BORRAR_CARACTERISTICA, c, 0);
            if let Err(e) = self.control(ranura, s, &[], 0) {
                crate::nota!("{} ranura {}: apagar U1 y U2: {}", self.nombre, ranura, e);
                return;
            }
        }
    }

    // --- Suspender un aparato ----------------------------------------------------------

    /// Un cliente ya no usa el aparato: cuando ninguno lo usa, se suspende.
    pub(super) fn pedir_suspender(&mut self, ranura: u8, cliente: u32, despertar: bool) -> R<()> {
        self.funcion_mut(ranura, cliente)?.suspendida = Some(despertar);
        let d = self.en_ranura(ranura)?;
        if !d.manejadores.is_empty() {
            self.funcion_mut(ranura, cliente)?.suspendida = None;
            return Err(ErrorUsb::nuevo("suspender un aparato que también usa el servicio", Causa::NoSoportado));
        }
        if d.dormido || d.funciones.iter().any(|f| f.cliente.is_some() && f.suspendida.is_none()) {
            return Ok(());
        }
        let despertar = d.funciones.iter().any(|f| f.suspendida == Some(true));
        let r = self.dormir_aparato(ranura, despertar);
        if r.is_err()
            && let Ok(f) = self.funcion_mut(ranura, cliente)
        {
            f.suspendida = None;
        }
        r
    }

    fn dormir_aparato(&mut self, ranura: u8, despertar: bool) -> R<()> {
        self.quitar_ahorro(ranura);
        self.esperar_control_remoto(ranura);
        let d = self.en_ranura(ranura)?;
        let despertar = despertar && d.config.as_ref().is_some_and(|c| c.atributos & SABE_DESPERTAR != 0);
        let (padre, puerto) = (d.padre, d.puerto_padre);
        let puntos: Vec<u8> = d.puntos.keys().copied().collect();
        self.avisar_despertar(ranura, despertar)?;
        for (i, &p) in puntos.iter().enumerate() {
            if let Err(f) = self.anfitrion.detener(ranura, p) {
                let e = self.de(&format!("detener el endpoint {:#04x}", p), f);
                self.seguir(ranura, &puntos[..i]);
                return Err(e);
            }
        }
        let r = match padre {
            None => self.anfitrion.suspender_puerto(puerto, despertar).map_err(|f| self.de("suspender su puerto", f)),
            Some(h) => self.dormir_puerto_hub(h, puerto),
        };
        match r {
            Ok(()) => {
                self.en_ranura_mut(ranura)?.dormido = true;
                Ok(())
            }
            Err(e) => {
                self.seguir(ranura, &puntos);
                Err(e)
            }
        }
    }

    fn seguir(&mut self, ranura: u8, puntos: &[u8]) {
        for &p in puntos {
            if let Err(f) = self.anfitrion.continuar(ranura, p) {
                crate::error!("{} ranura {}: continuar el endpoint {:#04x}: {}", self.nombre, ranura, p, f);
            }
        }
    }

    /// Le dice al aparato si puede pedir que lo despierten. En USB 3 lo pide
    /// cada función.
    fn avisar_despertar(&mut self, ranura: u8, si: bool) -> R<()> {
        let d = self.en_ranura(ranura)?;
        if d.enlace.velocidad >= Velocidad::Super {
            let suyas: Vec<u8> = d.funciones.iter().filter_map(|f| f.interfaces.first().copied()).collect();
            for i in suyas {
                // El byte alto del índice: bit 0, suspender la función; bit 1, puede despertar.
                let indice = u16::from(i) | if si { 0x0300 } else { 0 };
                let tipo_s = tipo_solicitud::SALIDA | tipo_solicitud::INTERFAZ;
                let s = SolicitudControl::nueva(tipo_s, solicitud::FIJAR_CARACTERISTICA, caracteristica::SUSPENDER_FUNCION, indice);
                match self.control(ranura, s, &[], 0) {
                    // Los que no tienen nada que suspender la rechazan.
                    Err(e) if e.es_rechazo() && !si => {}
                    r => drop(r?),
                }
            }
            return Ok(());
        }
        if d.config.as_ref().is_none_or(|c| c.atributos & SABE_DESPERTAR == 0) {
            return Ok(());
        }
        let que = if si { solicitud::FIJAR_CARACTERISTICA } else { solicitud::BORRAR_CARACTERISTICA };
        self.control(ranura, SolicitudControl::nueva(tipo_solicitud::SALIDA, que, caracteristica::DESPERTAR, 0), &[], 0).map(drop)
    }

    /// El aparato pidió despertar, o su puerto ya despertó.
    pub(super) fn despertar_aparato(&mut self, ranura: u8) {
        if let Err(e) = self.reanudar_aparato(ranura) {
            crate::error!("{} ranura {}: reanudarlo: {}", self.nombre, ranura, e);
        }
    }

    pub(super) fn reanudar_aparato(&mut self, ranura: u8) -> R<()> {
        let d = self.en_ranura_mut(ranura)?;
        for f in &mut d.funciones {
            f.suspendida = None;
        }
        if !d.dormido {
            return Ok(());
        }
        let (padre, puerto) = (d.padre, d.puerto_padre);
        let puntos: Vec<u8> = d.puntos.keys().copied().collect();
        match padre {
            None => self.anfitrion.reanudar_puerto(puerto).map_err(|f| self.de("reanudar su puerto", f))?,
            Some(h) => self.reanudar_puerto_hub(h, puerto)?,
        }
        self.en_ranura_mut(ranura)?.dormido = false;
        self.seguir(ranura, &puntos);
        self.avisar_despertar(ranura, false)
    }
}
