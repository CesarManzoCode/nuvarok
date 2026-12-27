//! ATT (volumen 3, parte F): el transporte de GATT, con su lado servidor sobre
//! la base de `gatt` y los procedimientos del lado cliente.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::datos::{Uuid, juntar, u16_en};
use crate::gatt::{Base, CARACTERISTICA, CCCD, CaracteristicaRemota, SERVICIO_PRIMARIO, ServicioRemoto, propiedad};
use crate::hci::Hci;
use crate::l2cap::{IdCanal, L2cap, Nivel, cid};
use crate::vinculos::Vinculos;

mod op {
    pub const ERROR: u8 = 0x01;
    pub const MTU: u8 = 0x02;
    pub const MTU_RESPUESTA: u8 = 0x03;
    pub const BUSCAR_INFORMACION: u8 = 0x04;
    pub const INFORMACION: u8 = 0x05;
    pub const BUSCAR_POR_VALOR: u8 = 0x06;
    pub const BUSCAR_POR_VALOR_RESPUESTA: u8 = 0x07;
    pub const LEER_POR_TIPO: u8 = 0x08;
    pub const LEER_POR_TIPO_RESPUESTA: u8 = 0x09;
    pub const LEER: u8 = 0x0a;
    pub const LEER_RESPUESTA: u8 = 0x0b;
    pub const LEER_TROZO: u8 = 0x0c;
    pub const LEER_TROZO_RESPUESTA: u8 = 0x0d;
    pub const LEER_VARIOS: u8 = 0x0e;
    pub const LEER_VARIOS_RESPUESTA: u8 = 0x0f;
    pub const LEER_POR_GRUPO: u8 = 0x10;
    pub const LEER_POR_GRUPO_RESPUESTA: u8 = 0x11;
    pub const ESCRIBIR: u8 = 0x12;
    pub const ESCRIBIR_RESPUESTA: u8 = 0x13;
    pub const PREPARAR: u8 = 0x16;
    pub const PREPARAR_RESPUESTA: u8 = 0x17;
    pub const EJECUTAR: u8 = 0x18;
    pub const EJECUTAR_RESPUESTA: u8 = 0x19;
    pub const AVISO: u8 = 0x1b;
    pub const INDICACION: u8 = 0x1d;
    pub const CONFIRMACION: u8 = 0x1e;
    pub const LEER_VARIOS_LARGOS: u8 = 0x20;
    pub const LEER_VARIOS_LARGOS_RESPUESTA: u8 = 0x21;
    pub const AVISOS_VARIOS: u8 = 0x23;
    pub const ORDEN_ESCRIBIR: u8 = 0x52;
    pub const ESCRITURA_FIRMADA: u8 = 0xd2;
}

mod error {
    pub const HANDLE: u8 = 0x01;
    pub const NO_SE_LEE: u8 = 0x02;
    pub const NO_SE_ESCRIBE: u8 = 0x03;
    pub const PDU: u8 = 0x04;
    pub const AUTENTICACION: u8 = 0x05;
    pub const NO_SOPORTADO: u8 = 0x06;
    pub const DESPLAZAMIENTO: u8 = 0x07;
    pub const COLA_LLENA: u8 = 0x09;
    pub const NO_ENCONTRADO: u8 = 0x0a;
    pub const LARGO: u8 = 0x0d;
    pub const CIFRADO: u8 = 0x0f;
    pub const GRUPO: u8 = 0x10;
}

/// El texto de un código de error de ATT.
pub fn texto_error(codigo: u8) -> &'static str {
    match codigo {
        0x01 => "handle inválido",
        0x02 => "no se puede leer",
        0x03 => "no se puede escribir",
        0x05 => "autenticación insuficiente",
        0x06 => "pedido no soportado",
        0x07 => "desplazamiento inválido",
        0x08 => "autorización insuficiente",
        0x0a => "atributo no encontrado",
        0x0c => "clave de cifrado demasiado corta",
        0x0d => "largo de valor inválido",
        0x0e => "error improbable",
        0x0f => "cifrado insuficiente",
        0x11 => "sin recursos",
        0x12 => "base desactualizada",
        0x13 => "valor no permitido",
        _ => "error de ATT",
    }
}

/// MTU que se propone.
const MTU: u16 = 517;
/// Lo más largo que mide un valor de atributo.
const MAX_VALOR: usize = 512;
const PLAZO_NS: i64 = 30_000_000_000;
const MAX_PREPARADAS: usize = 64;
const MAX_PEDIDOS: usize = 64;
const MAX_SERVICIOS: usize = 128;
const MAX_CARACTERISTICAS: usize = 512;

/// Lo que se le puede pedir al servidor del otro.
#[derive(Clone, Debug)]
pub enum Pedido {
    /// Todos los servicios con sus características y descriptores.
    Descubrir,
    Leer(u16),
    Escribir(u16, Vec<u8>),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Resultado {
    Servicios(Vec<ServicioRemoto>),
    Valor(Vec<u8>),
    Escrito,
    Fallo(String),
}

#[derive(Debug)]
pub enum EventoAtt {
    Resultado { enlace: u16, id: u32, resultado: Resultado },
    Aviso { enlace: u16, handle: u16, valor: Vec<u8> },
    /// Otro aparato escribió una característica de este equipo.
    Escrito { enlace: u16, handle: u16, valor: Vec<u8> },
    /// Un aparato pidió o dejó de pedir avisos de una característica.
    Suscripcion { enlace: u16, handle: u16, valor: u16 },
    /// Se comprobó una escritura firmada: hay que guardar el contador.
    Vinculos,
}

enum Fase {
    /// El handle que se lee y lo que ya llegó.
    Leyendo(u16, Vec<u8>),
    Escribiendo { handle: u16, resto: VecDeque<(u16, Vec<u8>)> },
    Ejecutando,
    Servicios(Vec<ServicioRemoto>),
    Caracteristicas { servicios: Vec<ServicioRemoto>, cual: usize, desde: u16 },
    Descriptores { servicios: Vec<ServicioRemoto>, cual: usize, caracteristica: usize, desde: u16 },
}

struct Portador {
    /// En BR/EDR, el canal L2CAP; en LE va por el canal fijo.
    canal: Option<IdCanal>,
    mtu: u16,
    mtu_pedido: bool,
    pedidos: VecDeque<(u32, Pedido)>,
    en_curso: Option<(u32, Fase, u8, i64)>,
    preparadas: Vec<(u16, u16, Vec<u8>)>,
    indicando: bool,
}

impl Portador {
    fn nuevo(canal: Option<IdCanal>) -> Portador {
        Portador {
            canal,
            mtu: 23,
            mtu_pedido: false,
            pedidos: VecDeque::new(),
            en_curso: None,
            preparadas: Vec::new(),
            indicando: false,
        }
    }
}

/// La seguridad de un enlace, para los permisos.
#[derive(Clone, Copy)]
pub struct Seguridad {
    pub nivel: Nivel,
    /// Hay claves guardadas: basta con cifrar.
    pub emparejado: bool,
}

#[derive(Default)]
pub struct Att {
    portadores: BTreeMap<u16, Portador>,
    pub eventos: VecDeque<EventoAtt>,
    siguiente: u32,
}

/// Lo que hace falta para mandar.
pub struct Salida<'a> {
    pub hci: &'a mut Hci,
    pub l2cap: &'a mut L2cap,
    pub ahora: i64,
}

impl Salida<'_> {
    fn mandar(&mut self, enlace: u16, canal: Option<IdCanal>, pdu: &[u8]) {
        match canal {
            Some(c) => {
                // Un canal cerrándose no admite más: el pedido vence solo.
                let _ = self.l2cap.enviar(self.hci, c, pdu, self.ahora);
            }
            None => {
                self.l2cap.enviar_fijo(self.hci, enlace, cid::ATT, pdu);
            }
        }
    }
}

fn pdu_error(pedido: u8, handle: u16, codigo: u8) -> Vec<u8> {
    let [a, b] = handle.to_le_bytes();
    vec![op::ERROR, pedido, a, b, codigo]
}

/// Si el enlace alcanza para lo que pide el atributo.
fn permitido(nivel: Nivel, s: Seguridad) -> Result<(), u8> {
    if s.nivel >= nivel {
        Ok(())
    } else if nivel == Nivel::Cifrado && s.emparejado {
        Err(error::CIFRADO)
    } else {
        Err(error::AUTENTICACION)
    }
}

fn leer_atributo(base: &Base, enlace: u16, handle: u16, s: Seguridad) -> Result<Vec<u8>, u8> {
    let a = base.buscar(handle).ok_or(error::HANDLE)?;
    if !a.lee {
        return Err(error::NO_SE_LEE);
    }
    permitido(a.nivel, s)?;
    if a.tipo == CCCD {
        return Ok(base.suscritos.get(&(enlace, handle)).copied().unwrap_or(0).to_le_bytes().to_vec());
    }
    Ok(a.valor.clone())
}

/// El rango de un pedido; inválido si empieza en 0 o está al revés.
fn rango(d: &[u8]) -> Result<(u16, u16), u16> {
    let (inicio, fin) = (u16_en(d, 0), u16_en(d, 2));
    if inicio == 0 || inicio > fin { Err(inicio) } else { Ok((inicio, fin)) }
}

impl Att {
    pub fn abrir(&mut self, enlace: u16, canal: Option<IdCanal>) {
        self.portadores.insert(enlace, Portador::nuevo(canal));
    }

    /// Los pedidos pendientes de un enlace que se cierra terminan en fallo.
    pub fn cerrar(&mut self, enlace: u16) {
        let Some(p) = self.portadores.remove(&enlace) else { return };
        for id in p.en_curso.map(|c| c.0).into_iter().chain(p.pedidos.into_iter().map(|c| c.0)) {
            let resultado = Resultado::Fallo(String::from("se cerró la conexión"));
            self.eventos.push_back(EventoAtt::Resultado { enlace, id, resultado });
        }
    }

    pub fn olvidar_todo(&mut self) {
        let ids: Vec<u16> = self.portadores.keys().copied().collect();
        for e in ids {
            self.cerrar(e);
        }
    }

    /// Encola un pedido; el resultado llega con el número devuelto.
    pub fn pedir(&mut self, s: &mut Salida, enlace: u16, pedido: Pedido) -> u32 {
        self.siguiente = self.siguiente.wrapping_add(1);
        let id = self.siguiente;
        match self.portadores.get_mut(&enlace) {
            Some(p) if p.pedidos.len() < MAX_PEDIDOS => {
                p.pedidos.push_back((id, pedido));
                self.seguir(s, enlace);
            }
            _ => {
                let resultado = Resultado::Fallo(String::from("no hay conexión o hay demasiados pedidos"));
                self.eventos.push_back(EventoAtt::Resultado { enlace, id, resultado });
            }
        }
        id
    }

    /// Escritura sin respuesta.
    pub fn escribir_sin_respuesta(&mut self, s: &mut Salida, enlace: u16, handle: u16, valor: &[u8]) {
        let Some(p) = self.portadores.get(&enlace) else { return };
        let n = valor.len().min(usize::from(p.mtu.saturating_sub(3)));
        let pdu = juntar(&[&[op::ORDEN_ESCRIBIR], &handle.to_le_bytes(), &valor[..n]]);
        s.mandar(enlace, p.canal, &pdu);
    }

    /// Avisa un valor propio a quien lo haya pedido.
    pub fn avisar(&mut self, s: &mut Salida, base: &Base, handle: u16, valor: &[u8]) {
        let Some(cccd) = base.cccd_de(handle) else { return };
        for (&enlace, p) in &mut self.portadores {
            let pide = base.suscritos.get(&(enlace, cccd)).copied().unwrap_or(0);
            let tipo = if pide & 1 != 0 {
                op::AVISO
            } else if pide & 2 != 0 && !p.indicando {
                p.indicando = true;
                op::INDICACION
            } else {
                continue;
            };
            let n = valor.len().min(usize::from(p.mtu.saturating_sub(3)));
            s.mandar(enlace, p.canal, &juntar(&[&[tipo], &handle.to_le_bytes(), &valor[..n]]));
        }
    }

    fn resultado(&mut self, enlace: u16, id: u32, resultado: Resultado) {
        self.eventos.push_back(EventoAtt::Resultado { enlace, id, resultado });
    }

    /// Empieza el siguiente pedido si no hay ninguno en curso.
    fn seguir(&mut self, s: &mut Salida, enlace: u16) {
        let Some(p) = self.portadores.get_mut(&enlace) else { return };
        if p.en_curso.is_some() {
            return;
        }
        let plazo = s.ahora.saturating_add(PLAZO_NS);
        // Antes de todo, el MTU (en BR/EDR es el del canal).
        if p.canal.is_none() && !p.mtu_pedido && !p.pedidos.is_empty() {
            p.mtu_pedido = true;
            p.en_curso = Some((0, Fase::Ejecutando, op::MTU, plazo));
            s.mandar(enlace, p.canal, &juntar(&[&[op::MTU], &MTU.to_le_bytes()]));
            return;
        }
        let Some((id, pedido)) = p.pedidos.pop_front() else { return };
        let (fase, pdu) = match pedido {
            Pedido::Descubrir => (
                Fase::Servicios(Vec::new()),
                juntar(&[&[op::LEER_POR_GRUPO], &[1, 0, 0xff, 0xff], &SERVICIO_PRIMARIO.a_att()]),
            ),
            Pedido::Leer(h) => (Fase::Leyendo(h, Vec::new()), juntar(&[&[op::LEER], &h.to_le_bytes()])),
            Pedido::Escribir(h, mut v) => {
                v.truncate(MAX_VALOR);
                let cabe = usize::from(p.mtu.saturating_sub(3));
                if v.len() <= cabe {
                    (Fase::Ejecutando, juntar(&[&[op::ESCRIBIR], &h.to_le_bytes(), &v]))
                } else {
                    // Escritura larga: se preparan los trozos y se ejecutan.
                    let n = usize::from(p.mtu.saturating_sub(5)).max(1);
                    let mut trozos: VecDeque<(u16, Vec<u8>)> =
                        v.chunks(n).enumerate().map(|(i, t)| ((i * n) as u16, t.to_vec())).collect();
                    let Some((desde, primero)) = trozos.pop_front() else { return };
                    let pdu = juntar(&[&[op::PREPARAR], &h.to_le_bytes(), &desde.to_le_bytes(), &primero]);
                    (Fase::Escribiendo { handle: h, resto: trozos }, pdu)
                }
            }
        };
        p.en_curso = Some((id, fase, pdu.first().copied().unwrap_or(0), plazo));
        s.mandar(enlace, p.canal, &pdu);
    }

    fn continuar(&mut self, s: &mut Salida, enlace: u16, id: u32, fase: Fase, pdu: Vec<u8>) {
        let Some(p) = self.portadores.get_mut(&enlace) else { return };
        p.en_curso = Some((id, fase, pdu.first().copied().unwrap_or(0), s.ahora.saturating_add(PLAZO_NS)));
        s.mandar(enlace, p.canal, &pdu);
    }

    /// El siguiente paso del descubrimiento a partir de la característica
    /// `desde` del servicio `cual`.
    fn pedir_caracteristicas(&mut self, s: &mut Salida, enlace: u16, id: u32, servicios: Vec<ServicioRemoto>, cual: usize, desde: u16) {
        match servicios.get(cual) {
            Some(serv) if desde != 0 && desde <= serv.fin => {
                let pdu = juntar(&[
                    &[op::LEER_POR_TIPO],
                    &desde.to_le_bytes(),
                    &serv.fin.to_le_bytes(),
                    &CARACTERISTICA.a_att(),
                ]);
                self.continuar(s, enlace, id, Fase::Caracteristicas { servicios, cual, desde }, pdu);
            }
            Some(_) => {
                let siguiente = servicios.get(cual + 1).map_or(0, |x| x.inicio);
                self.pedir_caracteristicas(s, enlace, id, servicios, cual + 1, siguiente);
            }
            None => self.pedir_descriptores(s, enlace, id, servicios, 0, 0),
        }
    }

    /// Busca los descriptores de la característica `(cual, n)` en adelante.
    fn pedir_descriptores(&mut self, s: &mut Salida, enlace: u16, id: u32, servicios: Vec<ServicioRemoto>, mut cual: usize, mut n: usize) {
        while let Some(serv) = servicios.get(cual) {
            let Some(c) = serv.caracteristicas.get(n) else {
                cual += 1;
                n = 0;
                continue;
            };
            let fin = serv.caracteristicas.get(n + 1).map_or(serv.fin, |x| x.declaracion.saturating_sub(1));
            if c.valor < fin {
                let desde = c.valor + 1;
                let pdu = juntar(&[&[op::BUSCAR_INFORMACION], &desde.to_le_bytes(), &fin.to_le_bytes()]);
                let fase = Fase::Descriptores { servicios, cual, caracteristica: n, desde };
                return self.continuar(s, enlace, id, fase, pdu);
            }
            n += 1;
        }
        self.resultado(enlace, id, Resultado::Servicios(servicios));
        self.seguir(s, enlace);
    }

    /// Una respuesta (o un error) del servidor del otro.
    fn respuesta(&mut self, s: &mut Salida, enlace: u16, codigo: u8, d: &[u8]) {
        let Some(p) = self.portadores.get_mut(&enlace) else { return };
        let Some((id, fase, pedido, plazo)) = p.en_curso.take() else { return };
        let es_error = codigo == op::ERROR;
        // La respuesta de cada pedido es su código más uno.
        let corresponde =
            if es_error { d.first() == Some(&pedido) } else { codigo == pedido.wrapping_add(1) };
        if !corresponde {
            p.en_curso = Some((id, fase, pedido, plazo));
            return;
        }
        if pedido == op::MTU {
            if !es_error {
                p.mtu = u16_en(d, 0).clamp(23, MTU);
            }
            return self.seguir(s, enlace);
        }
        let motivo = if es_error { d.get(3).copied().unwrap_or(0) } else { 0 };
        let mtu = p.mtu;
        let fallo = || Resultado::Fallo(format!("{} ({motivo:#04x})", texto_error(motivo)));
        match fase {
            Fase::Leyendo(handle, mut valor) => {
                // «No es largo» o un desplazamiento justo al final cierran la lectura.
                if es_error && !((motivo == 0x0b || motivo == error::DESPLAZAMIENTO) && !valor.is_empty()) {
                    self.resultado(enlace, id, fallo());
                } else {
                    let trozo = if es_error { &[][..] } else { d };
                    valor.extend_from_slice(trozo);
                    // Una respuesta llena puede seguir.
                    if trozo.len() + 1 >= usize::from(mtu) && valor.len() < MAX_VALOR {
                        let desde = valor.len() as u16;
                        let pdu = juntar(&[&[op::LEER_TROZO], &handle.to_le_bytes(), &desde.to_le_bytes()]);
                        return self.continuar(s, enlace, id, Fase::Leyendo(handle, valor), pdu);
                    }
                    self.resultado(enlace, id, Resultado::Valor(valor));
                }
            }
            Fase::Escribiendo { handle, mut resto } => {
                if es_error {
                    self.resultado(enlace, id, fallo());
                } else if let Some((desde, trozo)) = resto.pop_front() {
                    let pdu = juntar(&[&[op::PREPARAR], &handle.to_le_bytes(), &desde.to_le_bytes(), &trozo]);
                    return self.continuar(s, enlace, id, Fase::Escribiendo { handle, resto }, pdu);
                } else {
                    return self.continuar(s, enlace, id, Fase::Ejecutando, vec![op::EJECUTAR, 1]);
                }
            }
            Fase::Ejecutando => {
                let r = if es_error { fallo() } else { Resultado::Escrito };
                self.resultado(enlace, id, r);
            }
            Fase::Servicios(mut servicios) => {
                if es_error && motivo != error::NO_ENCONTRADO {
                    self.resultado(enlace, id, fallo());
                    return self.seguir(s, enlace);
                }
                let mut ultimo = 0xffff;
                if !es_error {
                    let largo = usize::from(d.first().copied().unwrap_or(0));
                    if largo == 6 || largo == 20 {
                        for r in d.get(1..).unwrap_or(&[]).chunks_exact(largo) {
                            let (inicio, fin) = (u16_en(r, 0), u16_en(r, 2));
                            let Some(uuid) = r.get(4..).and_then(Uuid::de_att) else { continue };
                            ultimo = fin;
                            if inicio <= fin && servicios.len() < MAX_SERVICIOS {
                                servicios.push(ServicioRemoto { uuid, inicio, fin, caracteristicas: Vec::new() });
                            }
                        }
                    }
                }
                if ultimo != 0xffff && servicios.len() < MAX_SERVICIOS {
                    let pdu = juntar(&[
                        &[op::LEER_POR_GRUPO],
                        &(ultimo + 1).to_le_bytes(),
                        &[0xff, 0xff],
                        &SERVICIO_PRIMARIO.a_att(),
                    ]);
                    return self.continuar(s, enlace, id, Fase::Servicios(servicios), pdu);
                }
                let desde = servicios.first().map_or(0, |x| x.inicio);
                return self.pedir_caracteristicas(s, enlace, id, servicios, 0, desde);
            }
            Fase::Caracteristicas { mut servicios, cual, desde } => {
                if es_error && motivo != error::NO_ENCONTRADO {
                    self.resultado(enlace, id, fallo());
                    return self.seguir(s, enlace);
                }
                let mut siguiente = 0;
                let largo = usize::from(d.first().copied().unwrap_or(0));
                let total: usize = servicios.iter().map(|x| x.caracteristicas.len()).sum();
                if !es_error
                    && (largo == 7 || largo == 21)
                    && let Some(serv) = servicios.get_mut(cual)
                {
                    for r in d.get(1..).unwrap_or(&[]).chunks_exact(largo) {
                        let declaracion = u16_en(r, 0);
                        let propiedades = r.get(2).copied().unwrap_or(0);
                        let valor = u16_en(r, 3);
                        let Some(uuid) = r.get(5..).and_then(Uuid::de_att) else { continue };
                        // Los handles tienen que avanzar, o no terminaría nunca.
                        if declaracion < desde || valor <= declaracion || total >= MAX_CARACTERISTICAS {
                            continue;
                        }
                        serv.caracteristicas.push(CaracteristicaRemota {
                            uuid,
                            propiedades,
                            declaracion,
                            valor,
                            cccd: None,
                            descriptores: Vec::new(),
                        });
                        siguiente = valor.saturating_add(1);
                    }
                }
                if siguiente == 0 {
                    let proximo = servicios.get(cual + 1).map_or(0, |x| x.inicio);
                    return self.pedir_caracteristicas(s, enlace, id, servicios, cual + 1, proximo);
                }
                return self.pedir_caracteristicas(s, enlace, id, servicios, cual, siguiente);
            }
            Fase::Descriptores { mut servicios, cual, caracteristica, desde } => {
                let mut ultimo = 0;
                let ancho = if d.first() == Some(&1) { 4 } else { 18 };
                if !es_error
                    && let Some(serv) = servicios.get_mut(cual)
                    && let Some(c) = serv.caracteristicas.get_mut(caracteristica)
                {
                    for r in d.get(1..).unwrap_or(&[]).chunks_exact(ancho) {
                        let handle = u16_en(r, 0);
                        let Some(uuid) = r.get(2..).and_then(Uuid::de_att) else { continue };
                        if handle < desde || c.descriptores.len() >= 32 {
                            continue;
                        }
                        ultimo = handle;
                        if uuid == CCCD {
                            c.cccd = Some(handle);
                        } else {
                            c.descriptores.push((handle, uuid));
                        }
                    }
                }
                let serv = servicios.get(cual);
                let fin = serv.map_or(0, |v| {
                    v.caracteristicas.get(caracteristica + 1).map_or(v.fin, |x| x.declaracion.saturating_sub(1))
                });
                if ultimo != 0 && ultimo < fin {
                    let desde = ultimo + 1;
                    let pdu = juntar(&[&[op::BUSCAR_INFORMACION], &desde.to_le_bytes(), &fin.to_le_bytes()]);
                    let fase = Fase::Descriptores { servicios, cual, caracteristica, desde };
                    return self.continuar(s, enlace, id, fase, pdu);
                }
                return self.pedir_descriptores(s, enlace, id, servicios, cual, caracteristica + 1);
            }
        }
        self.seguir(s, enlace);
    }

    /// Un pedido del otro a este servidor.
    #[allow(clippy::too_many_arguments)]
    fn servir(
        &mut self,
        enlace: u16,
        base: &mut Base,
        vinculos: &mut Vinculos,
        par: Option<crate::datos::Direccion>,
        seg: Seguridad,
        codigo: u8,
        d: &[u8],
    ) -> Option<Vec<u8>> {
        let p = self.portadores.get_mut(&enlace)?;
        let mtu = usize::from(p.mtu);
        let handle = u16_en(d, 0);
        let fallo = |h: u16, c: u8| Some(pdu_error(codigo, h, c));
        match codigo {
            op::MTU => {
                let suyo = u16_en(d, 0);
                let r = juntar(&[&[op::MTU_RESPUESTA], &MTU.to_le_bytes()]);
                if p.canal.is_none() {
                    p.mtu = suyo.clamp(23, MTU);
                }
                Some(r)
            }
            op::BUSCAR_INFORMACION => {
                let (inicio, fin) = match rango(d) {
                    Ok(r) => r,
                    Err(h) => return fallo(h, error::HANDLE),
                };
                let mut r = vec![op::INFORMACION, 0];
                for a in base.atributos.iter().filter(|a| a.handle >= inicio && a.handle <= fin) {
                    let uuid = a.tipo.a_att();
                    let formato = if uuid.len() == 2 { 1 } else { 2 };
                    if r[1] != 0 && r[1] != formato || r.len() + 2 + uuid.len() > mtu {
                        break;
                    }
                    r[1] = formato;
                    r.extend_from_slice(&a.handle.to_le_bytes());
                    r.extend_from_slice(&uuid);
                }
                if r[1] == 0 { fallo(inicio, error::NO_ENCONTRADO) } else { Some(r) }
            }
            op::BUSCAR_POR_VALOR => {
                let (inicio, fin) = match rango(d) {
                    Ok(r) => r,
                    Err(h) => return fallo(h, error::HANDLE),
                };
                let tipo = Uuid::de16(u16_en(d, 4));
                let valor = d.get(6..).unwrap_or(&[]);
                let mut r = vec![op::BUSCAR_POR_VALOR_RESPUESTA];
                for a in base.atributos.iter().filter(|a| a.handle >= inicio && a.handle <= fin) {
                    if a.tipo == tipo && a.valor == valor && a.lee && r.len() + 4 <= mtu {
                        let ultimo = if tipo == SERVICIO_PRIMARIO { base.fin_de_grupo(a.handle) } else { a.handle };
                        r.extend_from_slice(&a.handle.to_le_bytes());
                        r.extend_from_slice(&ultimo.to_le_bytes());
                    }
                }
                if r.len() == 1 { fallo(inicio, error::NO_ENCONTRADO) } else { Some(r) }
            }
            op::LEER_POR_TIPO | op::LEER_POR_GRUPO => {
                let (inicio, fin) = match rango(d) {
                    Ok(r) => r,
                    Err(h) => return fallo(h, error::HANDLE),
                };
                let Some(tipo) = d.get(4..).and_then(Uuid::de_att) else { return fallo(inicio, error::PDU) };
                let grupo = codigo == op::LEER_POR_GRUPO;
                if grupo && tipo != SERVICIO_PRIMARIO && tipo != crate::gatt::SERVICIO_SECUNDARIO {
                    return fallo(inicio, error::GRUPO);
                }
                let cabeza = if grupo { 4 } else { 2 };
                let mut r = vec![codigo + 1, 0];
                for a in base.atributos.iter().filter(|a| a.handle >= inicio && a.handle <= fin && a.tipo == tipo) {
                    let valor = match leer_atributo(base, enlace, a.handle, seg) {
                        Ok(v) => v,
                        // El primer error se dice; después se entrega lo hallado.
                        Err(e) if r[1] == 0 => return fallo(a.handle, e),
                        Err(_) => break,
                    };
                    let n = valor.len().min(mtu.saturating_sub(2 + cabeza)).min(255 - cabeza);
                    let largo = (cabeza + n) as u8;
                    if r[1] != 0 && (r[1] != largo || r.len() + usize::from(largo) > mtu) {
                        break;
                    }
                    r[1] = largo;
                    r.extend_from_slice(&a.handle.to_le_bytes());
                    if grupo {
                        r.extend_from_slice(&base.fin_de_grupo(a.handle).to_le_bytes());
                    }
                    r.extend_from_slice(&valor[..n]);
                }
                if r[1] == 0 { fallo(inicio, error::NO_ENCONTRADO) } else { Some(r) }
            }
            op::LEER | op::LEER_TROZO => {
                let desde = if codigo == op::LEER { 0 } else { usize::from(u16_en(d, 2)) };
                match leer_atributo(base, enlace, handle, seg) {
                    Ok(v) => match v.get(desde..) {
                        Some(resto) => Some(juntar(&[&[codigo + 1], &resto[..resto.len().min(mtu - 1)]])),
                        None => fallo(handle, error::DESPLAZAMIENTO),
                    },
                    Err(e) => fallo(handle, e),
                }
            }
            op::LEER_VARIOS | op::LEER_VARIOS_LARGOS => {
                if d.len() < 4 || d.len() % 2 != 0 {
                    return fallo(0, error::PDU);
                }
                let largos = codigo == op::LEER_VARIOS_LARGOS;
                let mut r = vec![codigo + 1];
                for h in d.chunks_exact(2).map(|h| u16::from_le_bytes([h[0], h[1]])) {
                    let v = match leer_atributo(base, enlace, h, seg) {
                        Ok(v) => v,
                        Err(e) => return fallo(h, e),
                    };
                    if largos {
                        r.extend_from_slice(&(v.len() as u16).to_le_bytes());
                    }
                    r.extend_from_slice(&v);
                }
                r.truncate(mtu);
                Some(r)
            }
            op::ESCRIBIR | op::ORDEN_ESCRIBIR | op::ESCRITURA_FIRMADA => {
                let mut valor = d.get(2..).unwrap_or(&[]);
                if codigo == op::ESCRITURA_FIRMADA {
                    // Solo en un enlace sin cifrar y de quien dio su CSRK.
                    let (antes, firma) = valor.split_at_checked(valor.len().checked_sub(12)?)?;
                    valor = antes;
                    let v = vinculos.buscar_mut(par?)?;
                    let (csrk, visto) = v.csrk_remota?;
                    let contador = u32::from_le_bytes(firma.get(..4)?.try_into().ok()?);
                    let mensaje = juntar(&[&[codigo], &handle.to_le_bytes(), valor]);
                    let esperada = cripto::bluetooth::firmar(&csrk, &mensaje, contador);
                    if contador < visto || !cripto::igual_constante(&esperada, firma) {
                        return None;
                    }
                    v.csrk_remota = Some((csrk, contador.saturating_add(1)));
                    self.eventos.push_back(EventoAtt::Vinculos);
                }
                // Las órdenes no tienen respuesta, tampoco de error.
                let r = self.escribir_propio(enlace, base, seg, handle, valor, codigo);
                match (codigo, r) {
                    (op::ESCRIBIR, Ok(())) => Some(vec![op::ESCRIBIR_RESPUESTA]),
                    (op::ESCRIBIR, Err(e)) => fallo(handle, e),
                    _ => None,
                }
            }
            op::PREPARAR => {
                let desde = u16_en(d, 2);
                let valor = d.get(4..).unwrap_or(&[]);
                let comprobado = match base.buscar(handle) {
                    None => Err(error::HANDLE),
                    Some(a) if !a.escribe => Err(error::NO_SE_ESCRIBE),
                    Some(a) => permitido(a.nivel, seg),
                };
                if let Err(e) = comprobado {
                    return fallo(handle, e);
                }
                if p.preparadas.len() >= MAX_PREPARADAS {
                    return fallo(handle, error::COLA_LLENA);
                }
                p.preparadas.push((handle, desde, valor.to_vec()));
                Some(juntar(&[&[op::PREPARAR_RESPUESTA], d]))
            }
            op::EJECUTAR => {
                let preparadas = core::mem::take(&mut p.preparadas);
                if d.first() == Some(&1) {
                    let mut juntos: BTreeMap<u16, Vec<u8>> = BTreeMap::new();
                    for (h, desde, trozo) in preparadas {
                        let v = juntos.entry(h).or_default();
                        if usize::from(desde) != v.len() {
                            return fallo(h, error::DESPLAZAMIENTO);
                        }
                        v.extend_from_slice(&trozo);
                        if v.len() > MAX_VALOR {
                            return fallo(h, error::LARGO);
                        }
                    }
                    for (h, v) in juntos {
                        if let Err(e) = self.escribir_propio(enlace, base, seg, h, &v, op::ESCRIBIR) {
                            return fallo(h, e);
                        }
                    }
                }
                Some(vec![op::EJECUTAR_RESPUESTA])
            }
            // Las órdenes desconocidas se callan.
            c if c & 0x40 != 0 => None,
            _ => fallo(0, error::NO_SOPORTADO),
        }
    }

    fn escribir_propio(
        &mut self,
        enlace: u16,
        base: &mut Base,
        seg: Seguridad,
        handle: u16,
        valor: &[u8],
        codigo: u8,
    ) -> Result<(), u8> {
        let a = base.buscar(handle).ok_or(error::HANDLE)?;
        let tipo_permitido = match codigo {
            op::ORDEN_ESCRIBIR => a.propiedades & propiedad::ESCRIBIR_SIN_RESPUESTA != 0,
            op::ESCRITURA_FIRMADA => a.propiedades & propiedad::ESCRITURA_FIRMADA != 0,
            _ => true,
        };
        if !a.escribe || !tipo_permitido {
            return Err(error::NO_SE_ESCRIBE);
        }
        if codigo != op::ESCRITURA_FIRMADA {
            permitido(a.nivel, seg)?;
        }
        if valor.len() > MAX_VALOR {
            return Err(error::LARGO);
        }
        if a.tipo == CCCD {
            let v: [u8; 2] = valor.try_into().map_err(|_| error::LARGO)?;
            let v = u16::from_le_bytes(v);
            base.suscritos.insert((enlace, handle), v);
            // El valor de la característica va justo antes de su CCCD.
            self.eventos.push_back(EventoAtt::Suscripcion { enlace, handle: handle.saturating_sub(1), valor: v });
        } else {
            base.fijar(handle, valor);
            self.eventos.push_back(EventoAtt::Escrito { enlace, handle, valor: valor.to_vec() });
        }
        Ok(())
    }

    /// Un PDU que llegó por el portador del enlace.
    #[allow(clippy::too_many_arguments)]
    pub fn recibir(
        &mut self,
        s: &mut Salida,
        base: &mut Base,
        vinculos: &mut Vinculos,
        par: Option<crate::datos::Direccion>,
        seg: Seguridad,
        enlace: u16,
        pdu: &[u8],
    ) {
        let Some((&codigo, d)) = pdu.split_first() else { return };
        let Some(p) = self.portadores.get_mut(&enlace) else { return };
        match codigo {
            op::ERROR
            | op::MTU_RESPUESTA
            | op::INFORMACION
            | op::BUSCAR_POR_VALOR_RESPUESTA
            | op::LEER_POR_TIPO_RESPUESTA
            | op::LEER_RESPUESTA
            | op::LEER_TROZO_RESPUESTA
            | op::LEER_VARIOS_RESPUESTA
            | op::LEER_POR_GRUPO_RESPUESTA
            | op::ESCRIBIR_RESPUESTA
            | op::PREPARAR_RESPUESTA
            | op::EJECUTAR_RESPUESTA
            | op::LEER_VARIOS_LARGOS_RESPUESTA => self.respuesta(s, enlace, codigo, d),
            op::AVISO | op::INDICACION => {
                if codigo == op::INDICACION {
                    s.mandar(enlace, p.canal, &[op::CONFIRMACION]);
                }
                if d.len() >= 2 {
                    let (handle, valor) = (u16_en(d, 0), d[2..].to_vec());
                    self.eventos.push_back(EventoAtt::Aviso { enlace, handle, valor });
                }
            }
            op::AVISOS_VARIOS => {
                let mut resto = d;
                while resto.len() >= 4 {
                    let (handle, largo) = (u16_en(resto, 0), usize::from(u16_en(resto, 2)));
                    let Some(valor) = resto.get(4..4 + largo) else { break };
                    self.eventos.push_back(EventoAtt::Aviso { enlace, handle, valor: valor.to_vec() });
                    resto = &resto[4 + largo..];
                }
            }
            op::CONFIRMACION => p.indicando = false,
            _ => {
                let canal = p.canal;
                if let Some(r) = self.servir(enlace, base, vinculos, par, seg, codigo, d) {
                    s.mandar(enlace, canal, &r);
                }
            }
        }
    }

    pub fn plazo(&self) -> Option<i64> {
        self.portadores.values().filter_map(|p| p.en_curso.as_ref().map(|c| c.3)).min()
    }

    /// Un pedido sin respuesta en 30 s deja el portador inservible.
    pub fn tic(&mut self, ahora: i64) {
        let vencidos: Vec<u16> = self
            .portadores
            .iter()
            .filter(|(_, p)| p.en_curso.as_ref().is_some_and(|c| ahora >= c.3))
            .map(|(&e, _)| e)
            .collect();
        for e in vencidos {
            self.cerrar(e);
        }
    }
}
