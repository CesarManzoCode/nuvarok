//! HID: teclados, ratones, mandos y los demás aparatos de entrada, por el
//! perfil clásico (HID 1.1.1: canales de control e interrupción sobre L2CAP) y
//! por HID sobre GATT (HOGP 1.0). Cada aparato se publica en el administrador
//! para la familia `entrada` con el protocolo de `hid::bluetooth`: el módulo
//! recibe el descriptor de informes y los informes enteros, y no sabe por cuál
//! de los dos vino.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use administrador::{AparatoPublicado, BusAparato};
use bluetooth_pila::Suceso;
use bluetooth_pila::att::{Pedido, Resultado};
use bluetooth_pila::datos::{Direccion, Lector, TipoDireccion, Uuid};
use bluetooth_pila::gatt::{ServicioRemoto, propiedad};
use bluetooth_pila::l2cap::{IdCanal, Modo, Nivel, Opciones};
use bluetooth_pila::sdp::Registro;
use controlador::Identidad;
use hid::bluetooth::{ENTRADA as A_MODULO, PEDIR, PONER, PRESENTAR};

use crate::perfil::{Contexto, Perfil, SucesoPuente};
use crate::perfiles::registros;

const PSM_CONTROL: u16 = 0x0011;
const PSM_INTERRUPCION: u16 = 0x0013;
const CLASE_HID: u16 = 0x1124;
const CLASE_DI: u16 = 0x1200;
/// HIDDescriptorList (HID 1.1.1, 5.3.4.7).
const ATRIBUTO_DESCRIPTORES: u16 = 0x0206;
const ATRIBUTO_VENDEDOR: u16 = 0x0201;
const ATRIBUTO_PRODUCTO: u16 = 0x0202;
const ATRIBUTO_VERSION: u16 = 0x0203;
/// Tipo de descriptor de informes en la lista.
const DESCRIPTOR_INFORMES: u64 = 0x22;

/// Tipos de mensaje HIDP (la mitad alta del encabezado).
mod hidp {
    pub const HANDSHAKE: u8 = 0x0;
    pub const CONTROL: u8 = 0x1;
    pub const GET_REPORT: u8 = 0x4;
    pub const SET_REPORT: u8 = 0x5;
    pub const DATA: u8 = 0xa;
    /// Parámetros de HID_CONTROL.
    pub const SUSPEND: u8 = 0x3;
    pub const EXIT_SUSPEND: u8 = 0x4;
    pub const DESENCHUFE: u8 = 0x5;
}

const SERVICIO_HID: Uuid = Uuid::de16(0x1812);
const SERVICIO_DIS: Uuid = Uuid::de16(0x180a);
const MAPA: Uuid = Uuid::de16(0x2a4b);
const PUNTO_CONTROL: Uuid = Uuid::de16(0x2a4c);
const INFORME: Uuid = Uuid::de16(0x2a4d);
const MODO_PROTOCOLO: Uuid = Uuid::de16(0x2a4e);
const PNP: Uuid = Uuid::de16(0x2a50);
const REFERENCIA_DE_INFORME: Uuid = Uuid::de16(0x2908);

const ENTRADA: u8 = 1;
const SALIDA: u8 = 2;

/// Lo que se espera a que el aparato abra los canales antes de abrirlos aquí.
const ESPERA_APERTURA: i64 = 1_500_000_000;
/// Lo que se espera una respuesta de HIDP.
/// Menos que lo que espera el módulo, para que le llegue el error.
const PLAZO_PEDIDO: i64 = 2_500_000_000;
/// Informes que se guardan mientras el módulo no abrió.
const MAX_GUARDADOS: usize = 32;
/// Pedidos del módulo en cola como mucho.
const MAX_COLA: usize = 16;
const MAX_DESCRIPTOR: usize = 4096;

/// Lo que se sabe de un aparato HID clásico: con esto se publica sin volver a
/// preguntar cuando él se conecta.
#[derive(Clone, Default)]
struct Ficha {
    fabricante: u16,
    producto: u16,
    version: u16,
    descriptor: Vec<u8>,
}

struct Informe {
    id: u8,
    tipo: u8,
    handle: u16,
    cccd: Option<u16>,
    propiedades: u8,
}

/// Una interfaz HID: en clásico hay una; en GATT, una por servicio HID.
#[derive(Default)]
struct Interfaz {
    descriptor: Vec<u8>,
    informes: Vec<Informe>,
    punto_control: u16,
    /// Lecturas GATT que faltan para publicar.
    faltan: usize,
    publicada: Option<u32>,
    abierta: bool,
    guardados: VecDeque<Vec<u8>>,
}

/// Qué espera una lectura o escritura GATT.
enum Espera {
    Mapa(usize),
    Referencia { interfaz: usize, handle: u16, cccd: Option<u16>, propiedades: u8 },
    Pnp,
    /// La petición de un módulo: interfaz, orden, el byte de número que se
    /// antepone a lo leído y hasta cuándo la espera.
    Modulo { interfaz: usize, orden: u8, numero: u8, vence: i64 },
}

/// Un pedido del módulo que va por el canal de control, uno a la vez.
struct PedidoHidp {
    /// `PEDIR` o `PONER`.
    orden: u8,
    trama: Vec<u8>,
    plazo: i64,
}

#[derive(Default)]
struct Aparato {
    le: bool,
    control: Option<IdCanal>,
    interrupcion: Option<IdCanal>,
    abrir_en: Option<i64>,
    ficha: Ficha,
    interfaces: Vec<Interfaz>,
    esperas: BTreeMap<u32, Espera>,
    en_curso: Option<PedidoHidp>,
    cola: VecDeque<PedidoHidp>,
}

#[derive(Default)]
pub struct Hid {
    aparatos: BTreeMap<Direccion, Aparato>,
    conocidos: BTreeMap<Direccion, Ficha>,
}

fn opciones() -> Opciones {
    Opciones { mtu: 1024, modo: Modo::Basico, nivel: Nivel::Cifrado }
}

fn nombre_de(ctx: &Contexto, d: Direccion) -> String {
    ctx.pila
        .vinculos()
        .buscar(d)
        .map(|v| v.nombre.clone())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| format!("aparato HID {d}"))
}

/// Publica la interfaz `i` del aparato para que la tome un módulo de entrada.
fn publicar(ctx: &mut Contexto, d: Direccion, i: usize, ficha: &Ficha) -> u32 {
    publicar_hid(ctx, "hid", &format!("bluetooth:{d}/hid{i}"), ficha.fabricante, ficha.producto)
}

/// Publica un aparato HID: su identidad lleva fabricante y producto.
pub fn publicar_hid(ctx: &mut Contexto, perfil: &'static str, ruta: &str, fabricante: u16, producto: u16) -> u32 {
    let propio = format!("hid:{fabricante:04x}:{producto:04x}");
    let aparato =
        AparatoPublicado::nuevo(BusAparato::Bluetooth, Identidad::otro("bluetooth", &[&propio, "hid"]), ruta, "hid");
    ctx.puentes.publicar_crudo(perfil, aparato)
}

/// La respuesta a `PRESENTAR`.
pub fn presentacion(fabricante: u16, producto: u16, version: u16, nombre: &str, descriptor: &[u8]) -> Vec<u8> {
    let largo = (0..=nombre.len().min(255)).rev().find(|&n| nombre.is_char_boundary(n)).unwrap_or(0);
    let cuanto = descriptor.len().min(usize::from(u16::MAX));
    let mut v = Vec::from([PRESENTAR]);
    for n in [fabricante, producto, version] {
        v.extend_from_slice(&n.to_le_bytes());
    }
    v.push(largo as u8);
    v.extend_from_slice(&nombre.as_bytes()[..largo]);
    v.extend_from_slice(&(cuanto as u16).to_le_bytes());
    v.extend_from_slice(&descriptor[..cuanto]);
    v
}

/// Un informe de entrada hacia el módulo.
pub fn mensaje_de_entrada(informe: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(informe.len().saturating_add(1));
    v.push(A_MODULO);
    v.extend_from_slice(informe);
    v
}

impl Aparato {
    fn interfaz_de(&mut self, ficha: u32) -> Option<(usize, &mut Interfaz)> {
        self.interfaces.iter_mut().enumerate().find(|(_, i)| i.publicada == Some(ficha))
    }

    fn retirar(&mut self, ctx: &mut Contexto) {
        for i in &mut self.interfaces {
            if let Some(f) = i.publicada.take() {
                ctx.puentes.retirar(f);
            }
        }
    }

    /// Un informe de entrada entero hacia el módulo.
    fn entrada(&mut self, ctx: &mut Contexto, i: usize, informe: Vec<u8>) {
        let Some(x) = self.interfaces.get_mut(i) else { return };
        match x.publicada {
            Some(f) if x.abierta => {
                ctx.puentes.enviar(f, mensaje_de_entrada(&informe));
            }
            _ => {
                if x.guardados.len() >= MAX_GUARDADOS {
                    x.guardados.pop_front();
                }
                x.guardados.push_back(informe);
            }
        }
    }

    /// Contesta una petición del módulo de la interfaz `i`: la orden, el
    /// estado y, si fue bien, el informe.
    fn contestar(&self, ctx: &mut Contexto, i: usize, orden: u8, r: Result<&[u8], &str>) {
        let Some(f) = self.interfaces.get(i).and_then(|x| x.publicada) else { return };
        let mut m = Vec::from([orden]);
        match r {
            Ok(informe) => {
                m.push(0);
                if orden == PEDIR {
                    m.extend_from_slice(informe);
                }
            }
            Err(t) => {
                // El protocolo solo lleva el estado: el motivo queda aquí.
                biblioteca::eprintln!("bluetooth: HID: {t}");
                m.push(1);
            }
        }
        ctx.puentes.enviar(f, m);
    }

    /// Manda el siguiente pedido HIDP en cola.
    fn siguiente(&mut self, ctx: &mut Contexto) {
        if self.en_curso.is_some() {
            return;
        }
        while let Some(mut p) = self.cola.pop_front() {
            let Some(c) = self.control else {
                self.contestar(ctx, 0, p.orden, Err("el canal de control está cerrado"));
                continue;
            };
            if let Err(t) = ctx.pila.enviar(c, &p.trama, ctx.ahora) {
                self.contestar(ctx, 0, p.orden, Err(t));
                continue;
            }
            p.plazo = ctx.ahora.saturating_add(PLAZO_PEDIDO);
            self.en_curso = Some(p);
            break;
        }
    }

    fn encolar(&mut self, ctx: &mut Contexto, orden: u8, trama: Vec<u8>) {
        if self.cola.len() >= MAX_COLA {
            self.contestar(ctx, 0, orden, Err("hay demasiados pedidos en espera"));
            return;
        }
        self.cola.push_back(PedidoHidp { orden, trama, plazo: 0 });
        self.siguiente(ctx);
    }

    /// Cuando ya están los dos canales y el descriptor, el aparato se publica.
    fn publicar_clasico(&mut self, ctx: &mut Contexto, d: Direccion) {
        if self.control.is_none() || self.interrupcion.is_none() || self.ficha.descriptor.is_empty() {
            return;
        }
        if self.interfaces.first().is_some_and(|i| i.publicada.is_some()) {
            return;
        }
        let ficha = publicar(ctx, d, 0, &self.ficha);
        match self.interfaces.first_mut() {
            Some(i) => i.publicada = Some(ficha),
            None => self.interfaces.push(Interfaz { publicada: Some(ficha), ..Interfaz::default() }),
        }
    }

    /// Lo que llega por el canal de control: la respuesta al pedido en curso o un
    /// desenchufe.
    fn control_dato(&mut self, ctx: &mut Contexto, d: Direccion, datos: &[u8]) {
        let Some((&cabeza, resto)) = datos.split_first() else { return };
        match cabeza >> 4 {
            hidp::CONTROL if cabeza & 0x0f == hidp::DESENCHUFE => {
                ctx.avisos.push(format!("{}: el aparato rompió el emparejamiento", nombre_de(ctx, d)));
                ctx.pila.olvidar(d, ctx.ahora);
            }
            hidp::HANDSHAKE => {
                let Some(p) = self.en_curso.take() else { return };
                match cabeza & 0x0f {
                    0 => self.contestar(ctx, 0, p.orden, Ok(&[])),
                    codigo => {
                        let t = match codigo {
                            1 => "el aparato no está listo",
                            2 => "número de informe inválido",
                            3 => "pedido no soportado",
                            4 => "parámetro inválido",
                            _ => "error del aparato",
                        };
                        self.contestar(ctx, 0, p.orden, Err(&format!("{t} (handshake {codigo})")));
                    }
                }
                self.siguiente(ctx);
            }
            hidp::DATA => {
                let Some(p) = self.en_curso.take() else { return };
                self.contestar(ctx, 0, p.orden, Ok(resto));
                self.siguiente(ctx);
            }
            _ => {}
        }
    }

    /// Un pedido del módulo en un aparato clásico. Los informes de salida no
    /// llevan respuesta.
    fn pedido_clasico(&mut self, ctx: &mut Contexto, orden: u8, cuerpo: &[u8]) {
        match (orden, cuerpo) {
            (PEDIR, &[tipo, numero, ..]) => {
                let mut trama = Vec::from([hidp::GET_REPORT << 4 | (tipo & 3)]);
                if numero != 0 {
                    trama.push(numero);
                }
                self.encolar(ctx, orden, trama);
            }
            // Los de salida van por el canal de interrupción.
            (PONER, [SALIDA, _, datos @ ..]) => {
                let Some(c) = self.interrupcion else { return };
                let mut trama = Vec::from([hidp::DATA << 4 | SALIDA]);
                trama.extend_from_slice(datos);
                if let Err(t) = ctx.pila.enviar(c, &trama, ctx.ahora) {
                    biblioteca::eprintln!("bluetooth: HID: no salió un informe: {t}");
                }
            }
            (PONER, &[tipo, _, ref datos @ ..]) => {
                let mut trama = Vec::from([hidp::SET_REPORT << 4 | (tipo & 3)]);
                trama.extend_from_slice(datos);
                self.encolar(ctx, orden, trama);
            }
            _ => {}
        }
    }

    /// Un pedido del módulo en un aparato LE: se traduce a GATT.
    fn pedido_le(&mut self, ctx: &mut Contexto, d: Direccion, i: usize, orden: u8, cuerpo: &[u8]) {
        let vence = ctx.ahora.saturating_add(PLAZO_PEDIDO);
        match (orden, cuerpo) {
            (PEDIR, &[tipo, numero, ..]) => {
                let Some(h) = self.informe(i, tipo, numero).map(|r| r.handle) else {
                    self.contestar(ctx, i, orden, Err("ese informe no existe"));
                    return;
                };
                match ctx.pila.gatt_pedir(d, Pedido::Leer(h), ctx.ahora) {
                    Ok(g) => {
                        self.esperas.insert(g, Espera::Modulo { interfaz: i, orden, numero, vence });
                    }
                    Err(t) => self.contestar(ctx, i, orden, Err(t)),
                }
            }
            (PONER, &[tipo, numero, ref datos @ ..]) => {
                // En GATT el número no va en el valor.
                let valor = if numero != 0 { datos.get(1..).unwrap_or(&[]) } else { datos };
                let Some((h, props)) = self.informe(i, tipo, numero).map(|r| (r.handle, r.propiedades)) else {
                    if tipo != SALIDA {
                        self.contestar(ctx, i, orden, Err("ese informe no existe"));
                    }
                    return;
                };
                if tipo == SALIDA {
                    if props & propiedad::ESCRIBIR_SIN_RESPUESTA != 0 {
                        ctx.pila.gatt_escribir_sin_respuesta(d, h, valor, ctx.ahora);
                    } else if let Err(t) = ctx.pila.gatt_pedir(d, Pedido::Escribir(h, valor.to_vec()), ctx.ahora) {
                        biblioteca::eprintln!("bluetooth: HID: no salió un informe: {t}");
                    }
                    return;
                }
                match ctx.pila.gatt_pedir(d, Pedido::Escribir(h, valor.to_vec()), ctx.ahora) {
                    Ok(g) => {
                        self.esperas.insert(g, Espera::Modulo { interfaz: i, orden, numero: 0, vence });
                    }
                    Err(t) => self.contestar(ctx, i, orden, Err(t)),
                }
            }
            _ => {}
        }
    }

    /// Antes de dormir (`true`) y al volver: se le dice al aparato.
    fn dormir(&mut self, ctx: &mut Contexto, d: Direccion, dormido: bool) {
        if self.le {
            let v = u8::from(!dormido);
            for x in self.interfaces.iter().filter(|x| x.publicada.is_some() && x.punto_control != 0) {
                ctx.pila.gatt_escribir_sin_respuesta(d, x.punto_control, &[v], ctx.ahora);
            }
        } else if let Some(c) = self.control {
            let parametro = if dormido { hidp::SUSPEND } else { hidp::EXIT_SUSPEND };
            if let Err(t) = ctx.pila.enviar(c, &[hidp::CONTROL << 4 | parametro], ctx.ahora) {
                biblioteca::eprintln!("bluetooth: HID: no se avisó al aparato: {t}");
            }
        }
    }

    /// Los pedidos LE de los que no llegó respuesta.
    fn vencidos(&mut self, ctx: &mut Contexto) {
        let ahora = ctx.ahora;
        let lista: Vec<(u32, usize, u8)> = self
            .esperas
            .iter()
            .filter_map(|(&g, e)| match e {
                Espera::Modulo { interfaz, orden, vence, .. } if ahora >= *vence => Some((g, *interfaz, *orden)),
                _ => None,
            })
            .collect();
        for (g, i, orden) in lista {
            self.esperas.remove(&g);
            self.contestar(ctx, i, orden, Err("el aparato no contestó"));
        }
    }

    fn informe(&self, i: usize, tipo: u8, numero: u8) -> Option<&Informe> {
        self.interfaces.get(i)?.informes.iter().find(|r| r.tipo == tipo && r.id == numero)
    }

    /// Llegó lo que faltaba de una interfaz GATT: se suscribe y se publica.
    fn completa(&mut self, ctx: &mut Contexto, d: Direccion, i: usize) {
        let Some(x) = self.interfaces.get_mut(i) else { return };
        if x.faltan != 0 || x.descriptor.is_empty() || x.publicada.is_some() {
            return;
        }
        for r in x.informes.iter().filter(|r| r.tipo == ENTRADA) {
            if let Some(c) = r.cccd {
                let _ = ctx.pila.gatt_pedir(d, Pedido::Escribir(c, alloc::vec![1, 0]), ctx.ahora);
            }
        }
        x.publicada = Some(publicar(ctx, d, i, &self.ficha));
    }

    /// El resultado de una lectura o escritura pedida por este perfil.
    fn resultado(&mut self, ctx: &mut Contexto, d: Direccion, id: u32, r: &Resultado) -> bool {
        let Some(espera) = self.esperas.remove(&id) else { return false };
        let valor = match r {
            Resultado::Valor(v) => Ok(v.as_slice()),
            Resultado::Escrito => Ok(&[][..]),
            Resultado::Fallo(t) => Err(t.as_str()),
            Resultado::Servicios(_) => Err("respuesta inesperada"),
        };
        match espera {
            Espera::Mapa(i) => {
                if let Some(x) = self.interfaces.get_mut(i) {
                    match valor {
                        Ok(v) if v.len() <= MAX_DESCRIPTOR => x.descriptor = v.to_vec(),
                        Ok(_) => ctx.avisos.push(format!("{d}: su descriptor de informes es demasiado largo")),
                        Err(t) => ctx.avisos.push(format!("{d}: no dio su descriptor de informes: {t}")),
                    }
                    x.faltan = x.faltan.saturating_sub(1);
                }
                self.completa(ctx, d, i);
            }
            Espera::Referencia { interfaz, handle, cccd, propiedades } => {
                if let Some(x) = self.interfaces.get_mut(interfaz) {
                    if let Ok([numero, tipo, ..]) = valor {
                        x.informes.push(Informe { id: *numero, tipo: *tipo, handle, cccd, propiedades });
                    }
                    x.faltan = x.faltan.saturating_sub(1);
                }
                self.completa(ctx, d, interfaz);
            }
            Espera::Pnp => {
                // Fuente (1), vendedor, producto y versión.
                if let Ok([_, a, b, c, e, f, g, ..]) = valor {
                    self.ficha.fabricante = u16::from_le_bytes([*a, *b]);
                    self.ficha.producto = u16::from_le_bytes([*c, *e]);
                    self.ficha.version = u16::from_le_bytes([*f, *g]);
                }
            }
            Espera::Modulo { interfaz, orden, numero, .. } => match valor {
                Ok(v) if numero != 0 && !v.is_empty() => {
                    let mut con_numero = Vec::from([numero]);
                    con_numero.extend_from_slice(v);
                    self.contestar(ctx, interfaz, orden, Ok(&con_numero));
                }
                otro => self.contestar(ctx, interfaz, orden, otro),
            },
        }
        true
    }

    /// Arma las interfaces de un aparato LE a partir de sus servicios.
    fn descubrir_le(&mut self, ctx: &mut Contexto, d: Direccion, servicios: &[ServicioRemoto]) {
        if self.interfaces.iter().any(|i| i.publicada.is_some()) {
            return;
        }
        self.interfaces.clear();
        self.esperas.clear();
        for c in servicios.iter().filter(|s| s.uuid == SERVICIO_DIS).flat_map(|s| &s.caracteristicas) {
            if c.uuid == PNP
                && let Ok(g) = ctx.pila.gatt_pedir(d, Pedido::Leer(c.valor), ctx.ahora)
            {
                self.esperas.insert(g, Espera::Pnp);
            }
        }
        for (i, s) in servicios.iter().filter(|s| s.uuid == SERVICIO_HID).enumerate() {
            let mut x = Interfaz::default();
            for c in &s.caracteristicas {
                let espera = match c.uuid {
                    u if u == MAPA => Some((c.valor, Espera::Mapa(i))),
                    u if u == INFORME => c.descriptores.iter().find(|(_, u)| *u == REFERENCIA_DE_INFORME).map(|&(h, _)| {
                        (h, Espera::Referencia { interfaz: i, handle: c.valor, cccd: c.cccd, propiedades: c.propiedades })
                    }),
                    u if u == PUNTO_CONTROL => {
                        x.punto_control = c.valor;
                        None
                    }
                    u if u == MODO_PROTOCOLO => {
                        // Modo informe (1): el de los descriptores.
                        ctx.pila.gatt_escribir_sin_respuesta(d, c.valor, &[1], ctx.ahora);
                        None
                    }
                    _ => None,
                };
                if let Some((handle, que)) = espera {
                    match ctx.pila.gatt_pedir(d, Pedido::Leer(handle), ctx.ahora) {
                        Ok(g) => {
                            self.esperas.insert(g, que);
                            x.faltan += 1;
                        }
                        Err(t) => ctx.avisos.push(format!("{d}: no se pudo leer su interfaz HID: {t}")),
                    }
                }
            }
            self.interfaces.push(x);
        }
    }

    /// El módulo pide la presentación: el descriptor y, detrás, lo que llegó
    /// mientras tanto.
    fn presentar(&mut self, ctx: &mut Contexto, d: Direccion, ficha: u32) {
        let nombre = nombre_de(ctx, d);
        let general = self.ficha.descriptor.clone();
        let (fabricante, producto, version, le) = (self.ficha.fabricante, self.ficha.producto, self.ficha.version, self.le);
        let Some((_, x)) = self.interfaz_de(ficha) else { return };
        x.abierta = true;
        let descriptor = if le { &x.descriptor } else { &general };
        ctx.puentes.enviar(ficha, presentacion(fabricante, producto, version, &nombre, descriptor));
        for informe in x.guardados.drain(..) {
            ctx.puentes.enviar(ficha, mensaje_de_entrada(&informe));
        }
    }
}

impl Hid {
    /// Versión 1: cuenta y cada ficha clásica.
    fn guardar(&self, ctx: &mut Contexto) {
        let mut v = Vec::from([1u8]);
        for (d, f) in &self.conocidos {
            v.extend_from_slice(&d.bytes);
            for n in [f.fabricante, f.producto, f.version, f.descriptor.len() as u16] {
                v.extend_from_slice(&n.to_le_bytes());
            }
            v.extend_from_slice(&f.descriptor);
        }
        ctx.guardado.poner("hid", v);
    }

    fn leer_guardado(datos: &[u8]) -> Option<BTreeMap<Direccion, Ficha>> {
        let mut l = Lector::nuevo(datos);
        if l.u8()? != 1 {
            return None;
        }
        let mut mapa = BTreeMap::new();
        while !l.vacio() {
            let d = Direccion::nueva(l.arreglo()?, TipoDireccion::Bredr);
            let (fabricante, producto, version, largo) = (l.u16()?, l.u16()?, l.u16()?, l.u16()?);
            let descriptor = l.bytes(largo.into())?.to_vec();
            mapa.insert(d, Ficha { fabricante, producto, version, descriptor });
        }
        Some(mapa)
    }

    fn por_canal(&mut self, id: IdCanal) -> Option<(Direccion, &mut Aparato)> {
        self.aparatos.iter_mut().find(|(_, a)| a.control == Some(id) || a.interrupcion == Some(id)).map(|(&d, a)| (d, a))
    }

    fn por_ficha(&mut self, ficha: u32) -> Option<(Direccion, &mut Aparato)> {
        self.aparatos
            .iter_mut()
            .find(|(_, a)| a.interfaces.iter().any(|i| i.publicada == Some(ficha)))
            .map(|(&d, a)| (d, a))
    }

    /// Los canales de un aparato clásico.
    fn abierto(&mut self, ctx: &mut Contexto, d: Direccion, id: IdCanal, psm: u16, entrante: bool) {
        let ficha = self.conocidos.get(&d).cloned();
        let a = self.aparatos.entry(d).or_default();
        if let Some(f) = ficha
            && a.ficha.descriptor.is_empty()
        {
            a.ficha = f;
        }
        a.abrir_en = None;
        if psm == PSM_CONTROL {
            a.control = Some(id);
            if !entrante && let Err(t) = ctx.pila.abrir_canal(d, PSM_INTERRUPCION, opciones(), ctx.ahora) {
                ctx.avisos.push(format!("{d}: no se abrió el canal de interrupción HID: {t}"));
            }
        } else {
            a.interrupcion = Some(id);
        }
        a.publicar_clasico(ctx, d);
    }
}

impl Perfil for Hid {
    fn nombre(&self) -> &'static str {
        "hid"
    }

    fn instalar(&mut self, ctx: &mut Contexto) {
        ctx.pila.escuchar(false, PSM_CONTROL, opciones());
        ctx.pila.escuchar(false, PSM_INTERRUPCION, opciones());
    }

    fn cargado(&mut self, ctx: &mut Contexto) {
        if let Some(m) = ctx.guardado.leer("hid").and_then(Hid::leer_guardado) {
            for (d, f) in m {
                self.conocidos.entry(d).or_insert(f);
            }
        }
    }

    fn conectado(&mut self, ctx: &mut Contexto, d: Direccion) {
        let central = ctx.pila.conexiones().any(|c| c.direccion == d && c.central);
        if !d.es_le()
            && central
            && let Some(f) = self.conocidos.get(&d)
        {
            let a = self.aparatos.entry(d).or_default();
            a.ficha = f.clone();
            a.abrir_en = Some(ctx.ahora.saturating_add(ESPERA_APERTURA));
        }
    }

    fn desconectado(&mut self, ctx: &mut Contexto, d: Direccion) {
        if let Some(mut a) = self.aparatos.remove(&d) {
            a.retirar(ctx);
        }
    }

    fn servicios(&mut self, ctx: &mut Contexto, d: Direccion, registros: &[Registro]) {
        let Some(r) = registros::de_clase(registros, CLASE_HID) else { return };
        let descriptor = registros::secuencia(r, ATRIBUTO_DESCRIPTORES).iter().find_map(|x| {
            match registros::elementos(x) {
                [bluetooth_pila::sdp::Elemento::Entero(t, _), bluetooth_pila::sdp::Elemento::Texto(b), ..]
                    if u64::try_from(*t) == Ok(DESCRIPTOR_INFORMES) && b.len() <= MAX_DESCRIPTOR =>
                {
                    Some(b.clone())
                }
                _ => None,
            }
        });
        let Some(descriptor) = descriptor else {
            ctx.avisos.push(format!("{d}: se anuncia como HID pero no da su descriptor de informes"));
            return;
        };
        let di = registros::de_clase(registros, CLASE_DI);
        let numero = |id| di.and_then(|r| registros::entero(r, id)).and_then(|v| u16::try_from(v).ok()).unwrap_or(0);
        let ficha = Ficha {
            fabricante: numero(ATRIBUTO_VENDEDOR),
            producto: numero(ATRIBUTO_PRODUCTO),
            version: numero(ATRIBUTO_VERSION),
            descriptor,
        };
        self.conocidos.insert(d, ficha.clone());
        self.guardar(ctx);
        let central = ctx.pila.conexiones().any(|c| c.direccion == d && c.central);
        let a = self.aparatos.entry(d).or_default();
        a.ficha = ficha;
        if central && a.control.is_none() && a.abrir_en.is_none() {
            a.abrir_en = Some(ctx.ahora.saturating_add(ESPERA_APERTURA));
        }
        a.publicar_clasico(ctx, d);
    }

    fn atributos(&mut self, ctx: &mut Contexto, d: Direccion, servicios: &[ServicioRemoto]) {
        if !servicios.iter().any(|s| s.uuid == SERVICIO_HID) {
            return;
        }
        let a = self.aparatos.entry(d).or_default();
        a.le = true;
        a.descubrir_le(ctx, d, servicios);
    }

    fn suceso(&mut self, ctx: &mut Contexto, s: &Suceso) -> bool {
        match s {
            Suceso::CanalAbierto { de, id, psm, entrante } if *psm == PSM_CONTROL || *psm == PSM_INTERRUPCION => {
                self.abierto(ctx, *de, *id, *psm, *entrante);
                true
            }
            Suceso::CanalDatos { id, datos } => {
                let Some((d, a)) = self.por_canal(*id) else { return false };
                if a.interrupcion == Some(*id) {
                    if let [cabeza, resto @ ..] = datos.as_slice()
                        && *cabeza == (hidp::DATA << 4 | ENTRADA)
                    {
                        a.entrada(ctx, 0, resto.to_vec());
                    }
                } else {
                    a.control_dato(ctx, d, datos);
                }
                true
            }
            Suceso::CanalCerrado { id, psm, motivo } if *psm == PSM_CONTROL || *psm == PSM_INTERRUPCION => {
                let Some((d, a)) = self.por_canal(*id) else {
                    // Falló al abrir: la identidad del canal no llegó a saberse.
                    ctx.avisos.push(format!("HID: no se abrió un canal: {motivo}"));
                    return true;
                };
                if a.control == Some(*id) {
                    a.control = None;
                    a.en_curso = None;
                    a.cola.clear();
                } else {
                    a.interrupcion = None;
                }
                a.retirar(ctx);
                if a.control.is_none() && a.interrupcion.is_none() {
                    self.aparatos.remove(&d);
                }
                true
            }
            Suceso::Gatt { de, id, resultado } => {
                self.aparatos.get_mut(de).is_some_and(|a| a.resultado(ctx, *de, *id, resultado))
            }
            Suceso::GattAviso { de, handle, valor } => {
                let Some(a) = self.aparatos.get_mut(de) else { return false };
                let hallado = a.interfaces.iter().enumerate().find_map(|(i, x)| {
                    x.informes.iter().find(|r| r.handle == *handle && r.tipo == ENTRADA).map(|r| (i, r.id))
                });
                let Some((i, numero)) = hallado else { return false };
                let mut informe = Vec::with_capacity(valor.len().saturating_add(1));
                if numero != 0 {
                    informe.push(numero);
                }
                informe.extend_from_slice(valor);
                a.entrada(ctx, i, informe);
                true
            }
            Suceso::Vinculos => {
                // Lo de un aparato olvidado se borra.
                let antes = self.conocidos.len();
                let v = ctx.pila.vinculos();
                self.conocidos.retain(|&d, _| v.buscar(d).is_some());
                if self.conocidos.len() != antes {
                    self.guardar(ctx);
                }
                false
            }
            _ => false,
        }
    }

    fn puente(&mut self, ctx: &mut Contexto, ficha: u32, s: SucesoPuente) {
        let Some((d, a)) = self.por_ficha(ficha) else { return };
        match s {
            // Se espera a que pida la presentación.
            SucesoPuente::Abierto => {}
            SucesoPuente::Cerrado => {
                if let Some((_, x)) = a.interfaz_de(ficha) {
                    x.abierta = false;
                }
            }
            SucesoPuente::Fallo(_) => {
                if let Some((_, x)) = a.interfaz_de(ficha) {
                    x.publicada = None;
                }
            }
            SucesoPuente::Mensaje { datos, .. } => {
                let Some((&orden, cuerpo)) = datos.split_first() else { return };
                let Some((i, _)) = a.interfaz_de(ficha) else { return };
                if orden == PRESENTAR {
                    a.presentar(ctx, d, ficha);
                } else if a.le {
                    a.pedido_le(ctx, d, i, orden, cuerpo);
                } else {
                    a.pedido_clasico(ctx, orden, cuerpo);
                }
            }
        }
    }

    fn energia(&mut self, ctx: &mut Contexto, dormido: bool) {
        for (&d, a) in &mut self.aparatos {
            a.dormir(ctx, d, dormido);
        }
    }

    fn detalle(&self, d: Direccion) -> Option<String> {
        let a = self.aparatos.get(&d)?;
        let publicadas = a.interfaces.iter().filter(|i| i.publicada.is_some()).count();
        (publicadas > 0).then(|| {
            format!(
                "entrada HID {}: {publicadas} interfaz(es) publicadas, fabricante {:04x}, producto {:04x}",
                if a.le { "sobre GATT" } else { "clásica" },
                a.ficha.fabricante,
                a.ficha.producto
            )
        })
    }

    fn plazo(&self) -> Option<i64> {
        self.aparatos
            .values()
            .flat_map(|a| {
                let le = a.esperas.values().filter_map(|e| match e {
                    Espera::Modulo { vence, .. } => Some(*vence),
                    _ => None,
                });
                [a.abrir_en, a.en_curso.as_ref().map(|p| p.plazo)].into_iter().flatten().chain(le)
            })
            .min()
    }

    fn tic(&mut self, ctx: &mut Contexto) {
        for (&d, a) in &mut self.aparatos {
            if a.abrir_en.is_some_and(|t| ctx.ahora >= t) {
                a.abrir_en = None;
                if a.control.is_none()
                    && let Err(t) = ctx.pila.abrir_canal(d, PSM_CONTROL, opciones(), ctx.ahora)
                {
                    ctx.avisos.push(format!("{d}: no se abrió el canal de control HID: {t}"));
                }
            }
            if a.en_curso.as_ref().is_some_and(|p| ctx.ahora >= p.plazo)
                && let Some(p) = a.en_curso.take()
            {
                a.contestar(ctx, 0, p.orden, Err("el aparato no contestó"));
                a.siguiente(ctx);
            }
            a.vencidos(ctx);
        }
    }
}
