//! El flujo punto a punto de un grupo: reparte los canales entre los extremos
//! de sus aparatos, los lleva por sus estados (códec, calidad, habilitar), crea
//! los CIS y mueve las tramas LC3 cada 10 ms.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use bluetooth_pila::att::Pedido;
use bluetooth_pila::datos::Direccion;
use bluetooth_pila::iso::{Iso, ParamCig, ParamCis};

use super::Miembro;
use super::bap::{self, Ajuste, Capacidad, contexto, estado, operacion};
use super::tarjeta::{ENTRADA, SALIDA, Tarjeta};
use crate::codecs::lc3::{Codificador, Decodificador};
use crate::perfil::Contexto;

const TRAMA_NS: i64 = 10_000_000;
const INTERVALO_US: u32 = 10_000;
const PLAZO_FASE: i64 = 6_000_000_000;
const PLAZO_SOLTAR: i64 = 3_000_000_000;
/// Sin nada que mover durante esto, se suelta.
const OCIO: i64 = 2_000_000_000;
/// Atraso de envío que ya no se recupera.
const ATRASO_MAXIMO: i64 = 50_000_000;
/// El camino de datos por HCI lleva las tramas tal cual (formato transparente).
const TRANSPARENTE: [u8; 5] = [0x03, 0, 0, 0, 0];

/// Un extremo de audio usado.
#[derive(Clone)]
pub struct Extremo {
    pub handle: u16,
    pub id: u8,
    /// Los canales de la tarjeta que lleva, en orden.
    pub canales: Vec<usize>,
    pub lugar: u32,
}

/// Un CIS: un aparato y sus extremos en cada sentido.
#[derive(Clone)]
pub struct Tramo {
    pub d: Direccion,
    pub oye: Option<Extremo>,
    pub habla: Option<Extremo>,
}

/// Lo que un grupo puede hacer.
pub struct Reparto {
    pub tramos: Vec<Tramo>,
    /// Ajuste y canales de la tarjeta.
    pub salida: Option<(Ajuste, u8)>,
    pub entrada: Option<Ajuste>,
}

fn extremo(m: &Miembro, handles: &[u16], canales: &[usize], lugar: u32) -> Option<Vec<Extremo>> {
    let v: Vec<Extremo> = handles
        .iter()
        .filter_map(|h| m.ases.get(h).map(|a| Extremo { handle: *h, id: a.id, canales: canales.to_vec(), lugar }))
        .collect();
    (!v.is_empty()).then_some(v)
}

/// Reparte izquierda y derecha entre los aparatos del grupo, y el micrófono.
pub(super) fn repartir(miembros: &[&Miembro]) -> Reparto {
    let mut tramos: Vec<Tramo> = Vec::new();
    let con_salida: Vec<&&Miembro> = miembros.iter().filter(|m| !m.handles.oye.is_empty()).take(2).collect();
    // El más modesto de los dos manda.
    let capacidades: Vec<&[Capacidad]> = con_salida.iter().map(|m| m.capacidades_oye.as_slice()).collect();
    let elegido = bap::elegir(&capacidades, 48_000);
    let ajuste = elegido.map(|e| e.0);
    let dos_en_uno = elegido.is_some_and(|e| e.1 == 2);
    if ajuste.is_some() {
        if let [a, b] = con_salida.as_slice() {
            // Quien dice ser el derecho lo es; si no, el primero es el izquierdo.
            let cambiados = a.lugar_oye & 3 == bap::DERECHA || b.lugar_oye & 3 == bap::IZQUIERDA;
            let (izq, der) = if cambiados { (b, a) } else { (a, b) };
            for (m, canal, lugar) in [(izq, 0, bap::IZQUIERDA), (der, 1, bap::DERECHA)] {
                if let Some(mut e) = extremo(m, &m.handles.oye[..1], &[canal], lugar) {
                    tramos.push(Tramo { d: m.d, oye: e.pop(), habla: None });
                }
            }
        } else if let [m] = con_salida.as_slice() {
            let lugar = m.lugar_oye & (bap::IZQUIERDA | bap::DERECHA);
            let estereo = lugar == 3;
            if estereo && m.handles.oye.len() >= 2 {
                for (i, l) in [bap::IZQUIERDA, bap::DERECHA].into_iter().enumerate() {
                    if let Some(mut e) = extremo(m, &m.handles.oye[i..=i], &[i], l) {
                        tramos.push(Tramo { d: m.d, oye: e.pop(), habla: None });
                    }
                }
            } else {
                let canales: &[usize] = if estereo && dos_en_uno { &[0, 1] } else { &[0] };
                // Un canal de un estéreo sin dos canales por extremo: mono.
                let lugar = if estereo && !dos_en_uno { bap::IZQUIERDA } else { lugar };
                if let Some(mut e) = extremo(m, &m.handles.oye[..1], canales, lugar) {
                    tramos.push(Tramo { d: m.d, oye: e.pop(), habla: None });
                }
            }
        }
    }
    let canales = tramos.iter().filter_map(|t| t.oye.as_ref()).flat_map(|e| &e.canales).max().map_or(0, |&c| c as u8 + 1);
    let salida = ajuste.filter(|_| canales > 0).map(|a| (a, canales));

    let mut entrada = None;
    if let Some((m, a)) = miembros
        .iter()
        .filter(|m| !m.handles.habla.is_empty())
        .find_map(|m| Some((m, bap::elegir(&[&m.capacidades_habla], 32_000)?.0)))
    {
        // El lugar más bajo que declare; ninguno si no dice.
        let lugar = m.lugar_habla & m.lugar_habla.wrapping_neg();
        if let Some(mut e) = extremo(m, &m.handles.habla[..1], &[0], lugar) {
            entrada = Some(a);
            let e = e.pop();
            match tramos.iter_mut().find(|t| t.d == m.d) {
                Some(t) => t.habla = e,
                None => tramos.push(Tramo { d: m.d, oye: None, habla: e }),
            }
        }
    }
    Reparto { tramos, salida, entrada }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum Fase {
    #[default]
    Reposo,
    Codec,
    Cig,
    Calidad,
    Habilitar,
    Cis,
    Corriendo,
    Soltando,
}

struct Activo {
    tramos: Vec<Tramo>,
    /// Con los dos sentidos se conversa.
    salida: Option<(Ajuste, u8)>,
    entrada: Option<Ajuste>,
    cig: u8,
    /// Los CIS, en el orden de los tramos, y los ya establecidos.
    cis: Vec<u16>,
    establecidos: BTreeSet<u16>,
    codificadores: Vec<Codificador>,
    decodificadores: BTreeMap<u16, Decodificador>,
    secuencia: u16,
    proximo: i64,
}

#[derive(Default)]
pub struct Flujo {
    fase: Fase,
    activo: Option<Activo>,
    plazo: Option<i64>,
    ocioso: Option<i64>,
}

/// Manda una operación al punto de control de un aparato.
fn operar(ctx: &mut Contexto, miembros: &mut BTreeMap<Direccion, Miembro>, d: Direccion, op: u8, partes: &[Vec<u8>]) {
    let Some(m) = miembros.get_mut(&d) else { return };
    if partes.is_empty() {
        return;
    }
    let mut v = Vec::from([op, partes.len() as u8]);
    for p in partes {
        v.extend_from_slice(p);
    }
    match ctx.pila.gatt_pedir(d, Pedido::Escribir(m.handles.control, v), ctx.ahora) {
        Ok(id) => m.operando(id, op),
        Err(t) => ctx.avisos.push(format!("LE Audio {d}: no se pudo {}: {t}", bap::nombre_de_operacion(op))),
    }
}

impl Activo {
    fn conversando(&self) -> bool {
        self.salida.is_some() && self.entrada.is_some()
    }

    /// Los extremos de un aparato: `(tramo, habla, extremo)`.
    fn extremos(&self, d: Direccion) -> impl Iterator<Item = (usize, bool, &Extremo)> {
        self.tramos.iter().enumerate().filter(move |(_, t)| t.d == d).flat_map(|(i, t)| {
            t.oye.iter().map(move |e| (i, false, e)).chain(t.habla.iter().map(move |e| (i, true, e)))
        })
    }

    fn aparatos(&self) -> BTreeSet<Direccion> {
        self.tramos.iter().map(|t| t.d).collect()
    }

    fn ajuste(&self, habla: bool) -> Option<Ajuste> {
        if habla { self.entrada } else { self.salida.map(|s| s.0) }
    }

    /// Todos los extremos usados están en alguno de `estados`.
    fn todos_en(&self, miembros: &BTreeMap<Direccion, Miembro>, estados: &[u8]) -> bool {
        self.tramos.iter().all(|t| {
            t.oye.iter().chain(&t.habla).all(|e| {
                miembros.get(&t.d).and_then(|m| m.ases.get(&e.handle)).is_some_and(|a| estados.contains(&a.estado))
            })
        })
    }

    fn phy(&self, ctx: &Contexto, miembros: &BTreeMap<Direccion, Miembro>) -> u8 {
        let todos_2m = self.aparatos().into_iter().all(|d| {
            miembros.get(&d).is_some_and(|m| {
                self.extremos(d)
                    .all(|(_, _, e)| m.ases.get(&e.handle).and_then(|a| a.preferencias).is_none_or(|p| p.phy == 0 || p.phy & 2 != 0))
            })
        });
        if todos_2m && ctx.pila.info().phy_2m() { 2 } else { 1 }
    }

    /// La latencia de un sentido, sin pasar de la que admite cada extremo.
    fn latencia(&self, miembros: &BTreeMap<Direccion, Miembro>, habla: bool) -> u16 {
        let Some(a) = self.ajuste(habla).or_else(|| self.ajuste(!habla)) else { return 100 };
        let mut v = bap::calidad(a, self.conversando()).latencia_ms;
        for t in &self.tramos {
            let e = if habla { &t.habla } else { &t.oye };
            let p = e
                .as_ref()
                .and_then(|e| miembros.get(&t.d)?.ases.get(&e.handle)?.preferencias)
                .map(|p| p.latencia_maxima);
            if let Some(p) = p.filter(|&p| p >= 5) {
                v = v.min(p);
            }
        }
        v
    }

    fn con_tramas(&self, miembros: &BTreeMap<Direccion, Miembro>) -> bool {
        self.aparatos().into_iter().any(|d| {
            miembros.get(&d).is_some_and(|m| {
                self.extremos(d).any(|(_, _, e)| m.ases.get(&e.handle).and_then(|a| a.preferencias).is_some_and(|p| p.con_tramas))
            })
        })
    }

    fn sdu(&self, t: &Tramo, habla: bool) -> u16 {
        let e = if habla { &t.habla } else { &t.oye };
        match (e, self.ajuste(habla)) {
            (Some(e), Some(a)) => a.octetos.saturating_mul(e.canales.len() as u16),
            _ => 0,
        }
    }
}

impl Flujo {
    pub(super) fn detalle(&self) -> Option<&'static str> {
        match self.fase {
            Fase::Reposo => None,
            Fase::Corriendo => Some("con audio"),
            Fase::Soltando => Some("soltando"),
            _ => Some("preparando"),
        }
    }

    /// Los CIS de este grupo.
    pub(super) fn es_cis(&self, cis: u16) -> bool {
        self.activo.as_ref().is_some_and(|a| a.cis.contains(&cis))
    }

    pub(super) fn plazo(&self) -> Option<i64> {
        let envio = self.activo.as_ref().filter(|a| self.fase == Fase::Corriendo && a.salida.is_some()).map(|a| a.proximo);
        [self.plazo, self.ocioso, envio].into_iter().flatten().min()
    }

    /// Lo que la tarjeta quiere contra lo que hay: empieza, rehace o suelta.
    pub(super) fn revisar(
        &mut self,
        ctx: &mut Contexto,
        miembros: &mut BTreeMap<Direccion, Miembro>,
        reparto: Reparto,
        tarjeta: &mut Tarjeta,
        cig: u8,
    ) {
        let (quiere_salida, quiere_entrada) = (tarjeta.corre(SALIDA), tarjeta.corre(ENTRADA));
        let nada = !quiere_salida && !quiere_entrada;
        // Qué sentidos tiene lo que hay.
        let hay = self.activo.as_ref().map(|a| (a.salida.is_some(), a.entrada.is_some()));
        match hay {
            Some(_) if self.fase == Fase::Soltando => {}
            Some((salida, entrada)) => {
                if (quiere_salida && !salida) || (quiere_entrada && !entrada) {
                    self.soltar(ctx, miembros);
                } else if nada {
                    self.ocioso.get_or_insert(ctx.ahora.saturating_add(OCIO));
                } else {
                    self.ocioso = None;
                }
            }
            None if !nada => self.empezar(ctx, miembros, reparto, tarjeta, cig, (quiere_salida, quiere_entrada)),
            None => {}
        }
    }

    fn empezar(
        &mut self,
        ctx: &mut Contexto,
        miembros: &mut BTreeMap<Direccion, Miembro>,
        reparto: Reparto,
        tarjeta: &mut Tarjeta,
        cig: u8,
        quiere: (bool, bool),
    ) {
        let salida = reparto.salida.filter(|_| quiere.0);
        let entrada = reparto.entrada.filter(|_| quiere.1);
        let mut tramos = reparto.tramos;
        for t in &mut tramos {
            if salida.is_none() {
                t.oye = None;
            }
            if entrada.is_none() {
                t.habla = None;
            }
        }
        tramos.retain(|t| t.oye.is_some() || t.habla.is_some());
        let codificadores: Option<Vec<Codificador>> = match salida {
            Some((a, canales)) => (0..canales).map(|_| Codificador::nuevo(a.frecuencia)).collect(),
            None => Some(Vec::new()),
        };
        let Some(codificadores) = codificadores.filter(|_| !tramos.is_empty()) else {
            tarjeta.averia(ctx, "el aparato no tiene un extremo de audio utilizable");
            return;
        };
        let activo = Activo {
            tramos,
            salida,
            entrada,
            cig,
            cis: Vec::new(),
            establecidos: BTreeSet::new(),
            codificadores,
            decodificadores: BTreeMap::new(),
            secuencia: 0,
            proximo: 0,
        };
        // La configuración se puede pedir con el extremo libre, con códec o con
        // calidad; si aún se está soltando, se espera su aviso.
        if !activo.todos_en(miembros, &[estado::LIBRE, estado::CODEC, estado::QOS]) {
            return;
        }
        let conversando = activo.conversando();
        for d in activo.aparatos() {
            let partes: Vec<Vec<u8>> = activo
                .extremos(d)
                .filter_map(|(_, habla, e)| {
                    let a = activo.ajuste(habla)?;
                    // Latencia buscada (baja o equilibrada) y LE 2M.
                    let mut v = Vec::from([e.id, if conversando { 1 } else { 2 }, 2]);
                    v.extend_from_slice(&bap::CODEC_LC3);
                    let c = bap::configuracion(a, e.lugar);
                    v.push(c.len() as u8);
                    v.extend(c);
                    Some(v)
                })
                .collect();
            operar(ctx, miembros, d, operacion::CODEC, &partes);
        }
        self.activo = Some(activo);
        self.fase = Fase::Codec;
        self.plazo = Some(ctx.ahora.saturating_add(PLAZO_FASE));
    }

    fn pasar(&mut self, ctx: &Contexto, fase: Fase) {
        self.fase = fase;
        self.plazo = (fase != Fase::Corriendo).then(|| ctx.ahora.saturating_add(PLAZO_FASE));
    }

    /// Algo cambió en los extremos: se sigue al siguiente paso si ya se puede.
    pub(super) fn avanzar(&mut self, ctx: &mut Contexto, miembros: &mut BTreeMap<Direccion, Miembro>) {
        let Some(a) = &mut self.activo else { return };
        match self.fase {
            Fase::Codec if a.todos_en(miembros, &[estado::CODEC]) => {
                let phy = a.phy(ctx, miembros);
                let cis: Vec<ParamCis> = a
                    .tramos
                    .iter()
                    .enumerate()
                    .map(|(i, t)| {
                        let habla = t.habla.is_some() && t.oye.is_none();
                        let reenvios = a.ajuste(habla).map_or(2, |x| bap::calidad(x, a.conversando()).reenvios);
                        ParamCis {
                            cis_id: i as u8,
                            sdu_ida: a.sdu(t, false),
                            sdu_vuelta: a.sdu(t, true),
                            phy_ida: phy,
                            phy_vuelta: phy,
                            reenvios_ida: reenvios,
                            reenvios_vuelta: reenvios,
                        }
                    })
                    .collect();
                let p = ParamCig {
                    cig_id: a.cig,
                    intervalo_ida: INTERVALO_US,
                    intervalo_vuelta: INTERVALO_US,
                    tramado: u8::from(a.con_tramas(miembros)),
                    latencia_ida: a.latencia(miembros, false),
                    latencia_vuelta: a.latencia(miembros, true),
                    cis,
                    ..ParamCig::default()
                };
                let (_, hci) = ctx.pila.isocronos();
                Iso::crear_cig(hci, &p);
                self.pasar(ctx, Fase::Cig);
            }
            Fase::Calidad if a.todos_en(miembros, &[estado::QOS]) => {
                let conversando = a.conversando();
                for d in a.aparatos() {
                    let contextos = miembros.get(&d).map_or((0, 0), |m| m.contextos);
                    let partes: Vec<Vec<u8>> = a
                        .extremos(d)
                        .map(|(_, habla, e)| {
                            let pedido = if conversando || habla { contexto::CONVERSACION } else { contexto::MEDIOS };
                            let hay = if habla { contextos.1 } else { contextos.0 };
                            // Si no lo ofrece ahora, «sin decir»; y si tampoco, se
                            // pide igual y que conteste por qué no.
                            let c = if hay & pedido == 0 && hay & contexto::SIN_DECIR != 0 {
                                contexto::SIN_DECIR
                            } else {
                                pedido
                            };
                            let m = bap::metadatos(c);
                            let mut v = Vec::from([e.id, m.len() as u8]);
                            v.extend(m);
                            v
                        })
                        .collect();
                    operar(ctx, miembros, d, operacion::HABILITAR, &partes);
                }
                self.pasar(ctx, Fase::Habilitar);
            }
            Fase::Habilitar if a.todos_en(miembros, &[estado::HABILITANDO, estado::HABILITANDO + 1]) => {
                let pares: Vec<(u16, u16)> =
                    a.tramos.iter().zip(&a.cis).filter_map(|(t, &c)| Some((c, ctx.pila.enlace_de(t.d)?))).collect();
                let (iso, hci) = ctx.pila.isocronos();
                iso.crear_cis(hci, &pares);
                self.pasar(ctx, Fase::Cis);
            }
            Fase::Calidad | Fase::Habilitar | Fase::Cis | Fase::Corriendo => {
                // El aparato soltó un extremo por su cuenta.
                if !a.todos_en(miembros, &[1, 2, 3, 4, 5]) {
                    self.soltar(ctx, miembros);
                }
            }
            _ => {}
        }
    }

    /// El controlador creó el grupo: se pide la calidad de cada extremo.
    pub(super) fn cig_creado(&mut self, ctx: &mut Contexto, miembros: &mut BTreeMap<Direccion, Miembro>, enlaces: &[u16]) {
        let Some(a) = &mut self.activo else { return };
        if self.fase != Fase::Cig || enlaces.len() != a.tramos.len() {
            return;
        }
        a.cis = enlaces.to_vec();
        let (phy, tramas) = (a.phy(ctx, miembros), u8::from(a.con_tramas(miembros)));
        for d in a.aparatos() {
            let Some(m) = miembros.get(&d) else { continue };
            let partes: Vec<Vec<u8>> = a
                .extremos(d)
                .filter_map(|(i, habla, e)| {
                    let x = a.ajuste(habla)?;
                    let c = bap::calidad(x, a.conversando());
                    let (min, max) = m
                        .ases
                        .get(&e.handle)
                        .and_then(|s| s.preferencias)
                        .map_or((bap::RETARDO_US, bap::RETARDO_US), |p| p.retardo);
                    let retardo = bap::RETARDO_US.max(min).min(max.max(min));
                    let mut v = Vec::from([e.id, a.cig, i as u8]);
                    v.extend_from_slice(&INTERVALO_US.to_le_bytes()[..3]);
                    v.extend_from_slice(&[tramas, phy]);
                    v.extend_from_slice(&a.sdu(a.tramos.get(i)?, habla).to_le_bytes());
                    v.push(c.reenvios);
                    v.extend_from_slice(&a.latencia(miembros, habla).to_le_bytes());
                    v.extend_from_slice(&retardo.to_le_bytes()[..3]);
                    Some(v)
                })
                .collect();
            operar(ctx, miembros, d, operacion::QOS, &partes);
        }
        self.pasar(ctx, Fase::Calidad);
    }

    pub(super) fn establecido(&mut self, ctx: &mut Contexto, miembros: &mut BTreeMap<Direccion, Miembro>, cis: u16) {
        let Some(a) = &mut self.activo else { return };
        let Some(i) = a.cis.iter().position(|&c| c == cis) else { return };
        if self.fase != Fase::Cis {
            return;
        }
        a.establecidos.insert(cis);
        let Some(t) = a.tramos.get(i) else { return };
        let (oye, habla) = (t.oye.is_some(), t.habla.is_some());
        let (_, hci) = ctx.pila.isocronos();
        if oye {
            Iso::ruta(hci, cis, false, TRANSPARENTE, 0, &[]);
        }
        if habla {
            Iso::ruta(hci, cis, true, TRANSPARENTE, 0, &[]);
            if let Some(d) = a.entrada.and_then(|x| Decodificador::nuevo(x.frecuencia)) {
                a.decodificadores.insert(cis, d);
            }
        }
        if a.establecidos.len() < a.cis.len() {
            return;
        }
        // Quien recibe es este equipo: que el aparato empiece a mandar.
        for d in a.aparatos() {
            let ids: Vec<u8> = a.extremos(d).filter(|(_, habla, _)| *habla).map(|(_, _, e)| e.id).collect();
            if ids.is_empty() {
                continue;
            }
            let Some(m) = miembros.get_mut(&d) else { continue };
            let mut v = Vec::from([operacion::LISTO_PARA_RECIBIR, ids.len() as u8]);
            v.extend(ids);
            match ctx.pila.gatt_pedir(d, Pedido::Escribir(m.handles.control, v), ctx.ahora) {
                Ok(id) => m.operando(id, operacion::LISTO_PARA_RECIBIR),
                Err(t) => ctx.avisos.push(format!("LE Audio {d}: el micrófono no empezará: {t}")),
            }
        }
        a.proximo = ctx.ahora;
        self.pasar(ctx, Fase::Corriendo);
    }

    /// Una trama capturada.
    pub(super) fn sdu(&mut self, ctx: &mut Contexto, cis: u16, estado: u8, datos: &[u8], tarjeta: &Tarjeta) {
        let Some(a) = &mut self.activo else { return };
        let Some(octetos) = a.entrada.map(|x| usize::from(x.octetos)) else { return };
        let Some(dec) = a.decodificadores.get_mut(&cis) else { return };
        let mut pcm = alloc::vec![0i16; dec.muestras()];
        let entera = estado == 0 && datos.len() == octetos;
        dec.decodificar(entera.then_some(datos), &mut pcm);
        tarjeta.capturar(ctx, &pcm);
    }

    pub(super) fn cerrado(&mut self, ctx: &mut Contexto, miembros: &mut BTreeMap<Direccion, Miembro>, cis: u16) {
        let Some(a) = &mut self.activo else { return };
        a.establecidos.remove(&cis);
        a.decodificadores.remove(&cis);
        if self.fase != Fase::Soltando {
            // Se cayó solo.
            self.soltar(ctx, miembros);
        } else if a.establecidos.is_empty() {
            self.terminar(ctx);
        }
    }

    fn terminar(&mut self, ctx: &mut Contexto) {
        if let Some(a) = self.activo.take()
            && !a.cis.is_empty()
        {
            let (_, hci) = ctx.pila.isocronos();
            Iso::quitar_cig(hci, a.cig);
        }
        self.fase = Fase::Reposo;
        self.plazo = None;
        self.ocioso = None;
    }

    /// Suelta los extremos y corta los CIS.
    pub(super) fn soltar(&mut self, ctx: &mut Contexto, miembros: &mut BTreeMap<Direccion, Miembro>) {
        if matches!(self.fase, Fase::Reposo | Fase::Soltando) {
            return;
        }
        let Some(a) = &mut self.activo else { return };
        for d in a.aparatos() {
            let ids: Vec<Vec<u8>> = a
                .extremos(d)
                .filter(|(_, _, e)| miembros.get(&d).and_then(|m| m.ases.get(&e.handle)).is_some_and(|s| (1..=5).contains(&s.estado)))
                .map(|(_, _, e)| Vec::from([e.id]))
                .collect();
            operar(ctx, miembros, d, operacion::SOLTAR, &ids);
        }
        if self.fase == Fase::Cis || self.fase == Fase::Corriendo {
            for &c in &a.cis {
                ctx.pila.iso_cortar(c);
            }
        }
        self.ocioso = None;
        if a.establecidos.is_empty() {
            self.terminar(ctx);
        } else {
            self.fase = Fase::Soltando;
            self.plazo = Some(ctx.ahora.saturating_add(PLAZO_SOLTAR));
        }
    }

    /// Algo falló: se cuenta a la tarjeta y se suelta.
    pub(super) fn fallo(
        &mut self,
        ctx: &mut Contexto,
        miembros: &mut BTreeMap<Direccion, Miembro>,
        tarjeta: &mut Tarjeta,
        texto: String,
    ) {
        if self.fase == Fase::Reposo {
            return;
        }
        tarjeta.averia(ctx, &texto);
        ctx.avisos.push(format!("LE Audio: {texto}"));
        self.soltar(ctx, miembros);
    }

    /// El paso del tiempo: plazos, el ocio y las tramas que toca mandar.
    pub(super) fn tic(&mut self, ctx: &mut Contexto, miembros: &mut BTreeMap<Direccion, Miembro>, tarjeta: &mut Tarjeta) {
        if self.plazo.is_some_and(|p| ctx.ahora >= p) {
            self.plazo = None;
            if self.fase == Fase::Soltando {
                self.terminar(ctx);
            } else {
                let que = format!("no hubo respuesta al preparar el audio (paso {:?})", self.fase);
                self.fallo(ctx, miembros, tarjeta, que);
            }
        }
        if self.ocioso.is_some_and(|p| ctx.ahora >= p) {
            self.soltar(ctx, miembros);
        }
        let corriendo = self.fase == Fase::Corriendo;
        let Some(a) = self.activo.as_mut().filter(|_| corriendo) else { return };
        let Some((ajuste, canales)) = a.salida else { return };
        let cuadros = ajuste.frecuencia as usize / 100;
        let octetos = usize::from(ajuste.octetos);
        let canales = usize::from(canales);
        if ctx.ahora.saturating_sub(a.proximo) > ATRASO_MAXIMO {
            a.proximo = ctx.ahora;
        }
        let mut mandadas = false;
        while ctx.ahora >= a.proximo {
            let pcm = tarjeta.tomar(cuadros, canales);
            let tramas: Vec<Vec<u8>> = a
                .codificadores
                .iter_mut()
                .enumerate()
                .map(|(c, cod)| {
                    let canal: Vec<i16> = pcm.iter().skip(c).step_by(canales).copied().collect();
                    let mut trama = alloc::vec![0; octetos];
                    cod.codificar(&canal, &mut trama);
                    trama
                })
                .collect();
            for (t, &cis) in a.tramos.iter().zip(&a.cis) {
                let Some(e) = &t.oye else { continue };
                let sdu: Vec<u8> = e.canales.iter().filter_map(|&c| tramas.get(c)).flatten().copied().collect();
                // Si el controlador no tiene sitio, esa trama se pierde.
                ctx.pila.iso_enviar(cis, a.secuencia, &sdu);
            }
            a.secuencia = a.secuencia.wrapping_add(1);
            a.proximo = a.proximo.saturating_add(TRAMA_NS);
            mandadas = true;
        }
        if mandadas {
            tarjeta.posiciones(ctx);
        }
    }
}
