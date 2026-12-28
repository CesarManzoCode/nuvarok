//! LE Audio: cliente de BAP, CAP, VCP y TMAP hacia auriculares y altavoces, y
//! la difusión Auracast en los dos sentidos. Los aparatos de un mismo conjunto
//! coordinado (dos audífonos sueltos) son una sola tarjeta de `sonido`.

mod bap;
mod difusion;
mod flujo;
mod tarjeta;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Canal;
use bluetooth_pila::Suceso;
use bluetooth_pila::att::{Pedido, Resultado};
use bluetooth_pila::datos::{Direccion, Uuid};
use bluetooth_pila::gatt::{Caracteristica, CaracteristicaRemota, Servicio, ServicioRemoto, propiedad};
use bluetooth_pila::iso::EventoIso;
use puente_bluetooth::sonido::{Punto, clase};

use self::bap::{Ajuste, Ase, Capacidad};
use self::difusion::Difusiones;
use self::flujo::{Flujo, Reparto, repartir};
use self::tarjeta::{ENTRADA, Orden, SALIDA, Tarjeta};
use crate::perfil::{Contexto, Perfil, SucesoPuente};
use crate::perfiles::audio::oyente::Oyente;

const PACS: Uuid = Uuid::de16(0x1850);
const ASCS: Uuid = Uuid::de16(0x184e);
const VCS: Uuid = Uuid::de16(0x1844);
const CSIS: Uuid = Uuid::de16(0x1846);
const TMAS: u16 = 0x1855;
const ROL_TMAP: u16 = 0x2b51;
/// Emisor y receptor de difusiones. Los demás papeles de TMAP exigen control de
/// llamadas o de medios, que no se ofrecen.
const ROLES_TMAP: u16 = 0x0030;

/// La etiqueta del volumen en VCS: poner, quitar el silencio y silenciar.
const PONER_VOLUMEN: u8 = 0x04;
const QUITAR_SILENCIO: u8 = 0x05;
const SILENCIAR: u8 = 0x06;

/// El grupo de un aparato: su conjunto coordinado, o él solo.
type Clave = [u8; 17];

#[derive(Default)]
struct Handles {
    /// Características PAC y ASE de cada sentido: `oye` es que el aparato
    /// recibe audio (Sink), `habla` que lo manda (Source).
    pac_oye: Vec<u16>,
    pac_habla: Vec<u16>,
    oye: Vec<u16>,
    habla: Vec<u16>,
    control: u16,
    volumen: Option<(u16, u16)>,
}

#[derive(Clone, Copy)]
enum Que {
    Pac(u16),
    LugarOye,
    LugarHabla,
    Contextos,
    Ase(u16),
    Volumen,
    Sirk,
}

#[derive(Clone, Copy)]
struct Volumen {
    nivel: u8,
    silencio: bool,
    contador: u8,
}

struct Miembro {
    d: Direccion,
    handles: Handles,
    /// Lo que se está leyendo.
    pendientes: BTreeMap<u32, Que>,
    /// Lo que puede cambiar y avisa: capacidades, lugares y contextos.
    vigilados: BTreeMap<u16, Que>,
    /// Los registros de cada característica PAC.
    pacs: BTreeMap<u16, Vec<Capacidad>>,
    /// Escrituras al punto de control: su operación.
    operando: BTreeMap<u32, u8>,
    capacidades_oye: Vec<Capacidad>,
    capacidades_habla: Vec<Capacidad>,
    lugar_oye: u32,
    lugar_habla: u32,
    /// Contextos disponibles: para recibir y para mandar.
    contextos: (u16, u16),
    ases: BTreeMap<u16, Ase>,
    volumen: Option<Volumen>,
    sirk: Option<[u8; 16]>,
    listo: bool,
}

impl Miembro {
    fn operando(&mut self, id: u32, op: u8) {
        self.operando.insert(id, op);
    }

    fn clave(&self) -> Clave {
        let mut c = [0; 17];
        match self.sirk {
            Some(s) => {
                c[0] = 1;
                c[1..].copy_from_slice(&s);
            }
            None => c[1..7].copy_from_slice(&self.d.bytes),
        }
        c
    }

    fn pedir(&mut self, ctx: &mut Contexto, handle: u16, que: Que) {
        if let Ok(id) = ctx.pila.gatt_pedir(self.d, Pedido::Leer(handle), ctx.ahora) {
            self.pendientes.insert(id, que);
        }
    }

    fn leido(&mut self, ctx: &Contexto, que: Que, v: &[u8]) {
        match que {
            Que::Pac(h) => {
                self.pacs.insert(h, bap::leer_pac(v));
                let juntar = |de: &[u16]| -> Vec<Capacidad> {
                    de.iter().filter_map(|h| self.pacs.get(h)).flatten().copied().collect()
                };
                self.capacidades_oye = juntar(&self.handles.pac_oye);
                self.capacidades_habla = juntar(&self.handles.pac_habla);
            }
            Que::LugarOye => self.lugar_oye = bap::le32(v),
            Que::LugarHabla => self.lugar_habla = bap::le32(v),
            Que::Contextos => {
                if let Some(&[a, b, c, d]) = v.first_chunk::<4>() {
                    self.contextos = (u16::from_le_bytes([a, b]), u16::from_le_bytes([c, d]));
                }
            }
            Que::Ase(h) => {
                if let Some(a) = bap::leer_ase(v) {
                    self.ases.insert(h, a);
                }
            }
            Que::Volumen => {
                if let [nivel, silencio, contador, ..] = *v {
                    self.volumen = Some(Volumen { nivel, silencio: silencio != 0, contador });
                }
            }
            Que::Sirk => {
                let Some((&tipo, valor)) = v.split_first() else { return };
                let Some(&clave) = valor.first_chunk::<16>() else { return };
                self.sirk = if tipo == 1 {
                    Some(clave)
                } else {
                    let v = ctx.pila.vinculos().buscar(self.d);
                    v.and_then(|v| v.ltk.or(v.ltk_propia)).and_then(|l| bap::descifrar_sirk(&l.clave, &clave))
                };
            }
        }
    }
}

struct Grupo {
    miembros: Vec<Direccion>,
    tarjeta: Tarjeta,
    flujo: Flujo,
    cig: u8,
    /// Volumen (0 a 255) y silencio que todavía no tienen todos.
    volumen: Option<(u8, bool)>,
}

#[derive(Default)]
pub struct LeAudio {
    miembros: BTreeMap<Direccion, Miembro>,
    grupos: BTreeMap<Clave, Grupo>,
    difusiones: Difusiones,
    oyente: Option<Oyente>,
    siguiente_cig: u8,
}

fn nombre_de(ctx: &Contexto, d: Direccion) -> String {
    ctx.pila
        .vinculos()
        .buscar(d)
        .map(|v| v.nombre.clone())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| format!("LE Audio {d}"))
}

fn reparto(miembros: &BTreeMap<Direccion, Miembro>, g: &[Direccion]) -> Reparto {
    let v: Vec<&Miembro> = g.iter().filter_map(|d| miembros.get(d)).filter(|m| m.listo).collect();
    repartir(&v)
}

/// Los puntos de la tarjeta de un grupo.
fn puntos(ctx: &Contexto, miembros: &BTreeMap<Direccion, Miembro>, g: &Grupo) -> Vec<Punto> {
    let Some(&primero) = g.miembros.first() else { return Vec::new() };
    let nombre = nombre_de(ctx, primero);
    let r = reparto(miembros, &g.miembros);
    let volumen = g.miembros.iter().all(|d| miembros.get(d).is_some_and(|m| m.handles.volumen.is_some()));
    let punto = |id: u32, entrada: bool, a: Ajuste, canales: u8, nombre: String| Punto {
        id,
        entrada,
        clase: if entrada { clase::MICROFONO } else { clase::AURICULARES },
        nombre,
        frecuencia: a.frecuencia,
        canales,
        latencia_us: bap::RETARDO_US + 100_000,
        volumen_propio: volumen && !entrada,
        detalle: format!("LE Audio, LC3, {} bytes por trama", a.octetos),
    };
    let mut v = Vec::new();
    if let Some((a, canales)) = r.salida {
        v.push(punto(SALIDA, false, a, canales, nombre.clone()));
    }
    if let Some(a) = r.entrada {
        v.push(punto(ENTRADA, true, a, 1, format!("Micrófono de {nombre}")));
    }
    v
}

/// Acerca el volumen de cada aparato al pedido, de a una operación (cada una
/// cambia el contador que exige la siguiente).
fn ajustar_volumen(ctx: &mut Contexto, miembros: &BTreeMap<Direccion, Miembro>, g: &mut Grupo) {
    let Some((nivel, silencio)) = g.volumen else { return };
    let mut falta = false;
    for d in &g.miembros {
        let Some(m) = miembros.get(d) else { continue };
        let (Some((_, control)), Some(v)) = (m.handles.volumen, m.volumen) else { continue };
        let op = if silencio {
            (!v.silencio).then(|| Vec::from([SILENCIAR, v.contador]))
        } else if v.silencio {
            Some(Vec::from([QUITAR_SILENCIO, v.contador]))
        } else {
            (v.nivel != nivel).then(|| Vec::from([PONER_VOLUMEN, v.contador, nivel]))
        };
        if let Some(op) = op {
            falta = true;
            let _ = ctx.pila.gatt_pedir(*d, Pedido::Escribir(control, op), ctx.ahora);
        }
    }
    if !falta {
        g.volumen = None;
    }
}

impl LeAudio {
    fn grupo_de(&self, d: Direccion) -> Option<Clave> {
        self.grupos.iter().find(|(_, g)| g.miembros.contains(&d)).map(|(&c, _)| c)
    }

    /// Recalcula la tarjeta de un grupo y lleva su flujo a lo que pide.
    fn revisar(&mut self, ctx: &mut Contexto, clave: Clave) {
        let Some(g) = self.grupos.get_mut(&clave) else { return };
        let p = puntos(ctx, &self.miembros, g);
        g.tarjeta.actualizar(ctx, "le-audio", p);
        let r = reparto(&self.miembros, &g.miembros);
        g.flujo.revisar(ctx, &mut self.miembros, r, &mut g.tarjeta, g.cig);
    }

    /// Ya se leyó todo de un aparato: entra a su grupo.
    fn agrupar(&mut self, ctx: &mut Contexto, d: Direccion) {
        let Some(m) = self.miembros.get_mut(&d) else { return };
        if m.listo || !m.pendientes.is_empty() {
            return;
        }
        if m.ases.is_empty() {
            ctx.avisos.push(format!("{}: no se pudieron leer sus extremos de audio", nombre_de(ctx, d)));
            self.miembros.remove(&d);
            return;
        }
        m.listo = true;
        let clave = m.clave();
        if !self.grupos.contains_key(&clave) {
            self.siguiente_cig = (self.siguiente_cig + 1) % 0xef;
            let g = Grupo {
                miembros: Vec::new(),
                tarjeta: Tarjeta::nueva(format!("bluetooth:{d}/le-audio")),
                flujo: Flujo::default(),
                cig: self.siguiente_cig,
                volumen: None,
            };
            self.grupos.insert(clave, g);
        }
        if let Some(g) = self.grupos.get_mut(&clave)
            && !g.miembros.contains(&d)
        {
            // El reparto cambia: lo que sonaba se rehace.
            g.flujo.soltar(ctx, &mut self.miembros);
            g.miembros.push(d);
        }
        self.revisar(ctx, clave);
    }

    fn quitar(&mut self, ctx: &mut Contexto, d: Direccion) {
        let clave = self.grupo_de(d);
        self.miembros.remove(&d);
        let Some(clave) = clave else { return };
        let Some(g) = self.grupos.get_mut(&clave) else { return };
        g.flujo.soltar(ctx, &mut self.miembros);
        g.miembros.retain(|&x| x != d);
        if g.miembros.is_empty() {
            g.tarjeta.retirar(ctx);
            self.grupos.remove(&clave);
        } else {
            self.revisar(ctx, clave);
        }
    }

    /// Un aviso de una característica de un miembro.
    fn aviso(&mut self, ctx: &mut Contexto, d: Direccion, handle: u16, valor: &[u8]) -> bool {
        let Some(m) = self.miembros.get_mut(&d) else { return false };
        if m.ases.contains_key(&handle) {
            m.leido(ctx, Que::Ase(handle), valor);
        } else if handle == m.handles.control {
            // Operación, cuántos y por cada uno: extremo, código y motivo.
            if let Some((&[op, _], resto)) = valor.split_first_chunk::<2>()
                && let Some(&[_, codigo, motivo]) = resto.chunks_exact(3).find(|p| p[1] != 0).and_then(|p| p.first_chunk::<3>())
            {
                let t = format!(
                    "{} rechazó {}: código {codigo:#04x}, motivo {motivo:#04x}",
                    nombre_de(ctx, d),
                    bap::nombre_de_operacion(op)
                );
                if let Some(c) = self.grupo_de(d)
                    && let Some(g) = self.grupos.get_mut(&c)
                {
                    g.flujo.fallo(ctx, &mut self.miembros, &mut g.tarjeta, t);
                } else {
                    ctx.avisos.push(t);
                }
            }
            return true;
        } else if let Some(&que) = m.vigilados.get(&handle) {
            match que {
                // Los registros pueden no caber en el aviso: se leen enteros.
                Que::Pac(_) => m.pedir(ctx, handle, que),
                _ => {
                    m.leido(ctx, que, valor);
                    if m.listo
                        && let Some(c) = self.grupo_de(d)
                    {
                        self.revisar(ctx, c);
                    }
                }
            }
            return true;
        } else if m.handles.volumen.is_some_and(|(estado, _)| estado == handle) {
            m.leido(ctx, Que::Volumen, valor);
            if let Some(c) = self.grupo_de(d)
                && let Some(g) = self.grupos.get_mut(&c)
            {
                ajustar_volumen(ctx, &self.miembros, g);
            }
            return true;
        } else {
            return false;
        }
        if let Some(c) = self.grupo_de(d)
            && let Some(g) = self.grupos.get_mut(&c)
        {
            g.flujo.avanzar(ctx, &mut self.miembros);
        }
        // Un extremo que quedó libre deja empezar lo que esperaba.
        if let Some(c) = self.grupo_de(d) {
            self.revisar(ctx, c);
        }
        true
    }

    /// La respuesta a un pedido de GATT de un miembro.
    fn respuesta(&mut self, ctx: &mut Contexto, d: Direccion, id: u32, resultado: &Resultado) -> bool {
        let Some(m) = self.miembros.get_mut(&d) else { return false };
        if let Some(que) = m.pendientes.remove(&id) {
            match resultado {
                Resultado::Valor(v) => m.leido(ctx, que, v),
                // Antes de cifrar es lo normal: se vuelve a descubrir.
                Resultado::Fallo(t) => biblioteca::eprintln!("bluetooth: {d}: LE Audio: {t}"),
                _ => {}
            }
            if !m.listo {
                self.agrupar(ctx, d);
            } else if let Some(c) = self.grupo_de(d) {
                self.revisar(ctx, c);
            }
            return true;
        }
        if let Some(op) = m.operando.remove(&id) {
            if let Resultado::Fallo(t) = resultado {
                let t = format!("{}: no se pudo {}: {t}", nombre_de(ctx, d), bap::nombre_de_operacion(op));
                if let Some(c) = self.grupo_de(d)
                    && let Some(g) = self.grupos.get_mut(&c)
                {
                    g.flujo.fallo(ctx, &mut self.miembros, &mut g.tarjeta, t);
                }
            }
            return true;
        }
        false
    }

    fn iso(&mut self, ctx: &mut Contexto, e: &EventoIso) -> bool {
        if self.difusiones.iso(ctx, e, self.oyente.as_ref()) {
            return true;
        }
        let de_cis = |grupos: &BTreeMap<Clave, Grupo>, cis: u16| grupos.iter().find(|(_, g)| g.flujo.es_cis(cis)).map(|(&c, _)| c);
        match e {
            EventoIso::Cig { cig_id, enlaces } => {
                let Some(g) = self.grupos.values_mut().find(|g| g.cig == *cig_id) else { return false };
                g.flujo.cig_creado(ctx, &mut self.miembros, enlaces);
                true
            }
            EventoIso::Establecido { cis, .. } => {
                let Some(g) = de_cis(&self.grupos, *cis).and_then(|c| self.grupos.get_mut(&c)) else { return false };
                g.flujo.establecido(ctx, &mut self.miembros, *cis);
                true
            }
            EventoIso::Sdu { enlace, estado, datos, .. } => {
                let Some(g) = de_cis(&self.grupos, *enlace).and_then(|c| self.grupos.get_mut(&c)) else { return false };
                g.flujo.sdu(ctx, *enlace, *estado, datos, &g.tarjeta);
                true
            }
            EventoIso::Cerrado { cis, .. } => {
                let Some(clave) = de_cis(&self.grupos, *cis) else { return false };
                if let Some(g) = self.grupos.get_mut(&clave) {
                    g.flujo.cerrado(ctx, &mut self.miembros, *cis);
                }
                self.revisar(ctx, clave);
                true
            }
            EventoIso::Fallo { que, estado } => {
                let t = format!("no se pudo {que} (estado {estado:#04x})");
                for g in self.grupos.values_mut() {
                    g.flujo.fallo(ctx, &mut self.miembros, &mut g.tarjeta, t.clone());
                }
                !self.grupos.is_empty()
            }
            _ => false,
        }
    }
}

fn caracteristicas(servicios: &[ServicioRemoto], servicio: Uuid) -> impl Iterator<Item = &CaracteristicaRemota> {
    servicios.iter().filter(move |s| s.uuid == servicio).flat_map(|s| &s.caracteristicas)
}

impl Perfil for LeAudio {
    fn nombre(&self) -> &'static str {
        "le-audio"
    }

    fn instalar(&mut self, ctx: &mut Contexto) {
        let rol = Caracteristica::nueva(Uuid::de16(ROL_TMAP), propiedad::LEER, &ROLES_TMAP.to_le_bytes());
        ctx.pila.ofrecer_gatt(Servicio { uuid: Uuid::de16(TMAS), caracteristicas: Vec::from([rol]) });
    }

    fn salida_de_audio(&mut self, canal: &mut Option<Canal>) {
        if self.oyente.is_none()
            && let Some(c) = canal.take()
        {
            match Oyente::nuevo(c) {
                Ok(o) => self.oyente = Some(o),
                Err(t) => biblioteca::eprintln!("bluetooth: las difusiones no sonarán: {t}"),
            }
        }
    }

    fn atributos(&mut self, ctx: &mut Contexto, d: Direccion, servicios: &[ServicioRemoto]) {
        if self.miembros.get(&d).is_some_and(|m| m.listo) {
            return;
        }
        let mut h = Handles::default();
        let mut leer: Vec<(u16, Que)> = Vec::new();
        let mut avisos: Vec<u16> = Vec::new();
        for c in caracteristicas(servicios, PACS) {
            let que = match c.uuid {
                u if u == Uuid::de16(0x2bc9) => {
                    h.pac_oye.push(c.valor);
                    Que::Pac(c.valor)
                }
                u if u == Uuid::de16(0x2bcb) => {
                    h.pac_habla.push(c.valor);
                    Que::Pac(c.valor)
                }
                u if u == Uuid::de16(0x2bca) => Que::LugarOye,
                u if u == Uuid::de16(0x2bcc) => Que::LugarHabla,
                u if u == Uuid::de16(0x2bcd) => Que::Contextos,
                _ => continue,
            };
            leer.push((c.valor, que));
            avisos.extend(c.cccd);
        }
        let vigilados: BTreeMap<u16, Que> = leer.iter().copied().collect();
        for c in caracteristicas(servicios, ASCS) {
            if c.uuid == Uuid::de16(0x2bc4) {
                h.oye.push(c.valor);
            } else if c.uuid == Uuid::de16(0x2bc5) {
                h.habla.push(c.valor);
            } else if c.uuid == Uuid::de16(0x2bc6) {
                h.control = c.valor;
            } else {
                continue;
            }
            if c.uuid != Uuid::de16(0x2bc6) {
                leer.push((c.valor, Que::Ase(c.valor)));
            }
            avisos.extend(c.cccd);
        }
        if h.control == 0 || (h.oye.is_empty() && h.habla.is_empty()) {
            return;
        }
        let vcs = |u: u16| caracteristicas(servicios, VCS).find(|c| c.uuid == Uuid::de16(u));
        if let (Some(e), Some(c)) = (vcs(0x2b7d), vcs(0x2b7e)) {
            h.volumen = Some((e.valor, c.valor));
            leer.push((e.valor, Que::Volumen));
            avisos.extend(e.cccd);
        }
        if let Some(c) = caracteristicas(servicios, CSIS).find(|c| c.uuid == Uuid::de16(0x2b84)) {
            leer.push((c.valor, Que::Sirk));
        }
        for cccd in avisos {
            let _ = ctx.pila.gatt_pedir(d, Pedido::Escribir(cccd, alloc::vec![1, 0]), ctx.ahora);
        }
        let mut m = Miembro {
            d,
            handles: h,
            pendientes: BTreeMap::new(),
            vigilados,
            pacs: BTreeMap::new(),
            operando: BTreeMap::new(),
            capacidades_oye: Vec::new(),
            capacidades_habla: Vec::new(),
            lugar_oye: 0,
            lugar_habla: 0,
            contextos: (0, 0),
            ases: BTreeMap::new(),
            volumen: None,
            sirk: None,
            listo: false,
        };
        for (handle, que) in leer {
            m.pedir(ctx, handle, que);
        }
        self.miembros.insert(d, m);
    }

    fn desconectado(&mut self, ctx: &mut Contexto, d: Direccion) {
        self.quitar(ctx, d);
    }

    fn energia(&mut self, ctx: &mut Contexto, dormir: bool) {
        if dormir {
            for g in self.grupos.values_mut() {
                g.tarjeta.averia(ctx, "el equipo va a dormir");
                g.flujo.soltar(ctx, &mut self.miembros);
            }
            self.difusiones.parar(ctx);
        }
    }

    fn suceso(&mut self, ctx: &mut Contexto, s: &Suceso) -> bool {
        match s {
            Suceso::Gatt { de, id, resultado } => self.respuesta(ctx, *de, *id, resultado),
            Suceso::GattAviso { de, handle, valor } => self.aviso(ctx, *de, *handle, valor),
            Suceso::Iso(e) => self.iso(ctx, e),
            Suceso::Difusion(d) => {
                self.difusiones.visto(ctx, d);
                true
            }
            Suceso::EventoLe { sub, datos } => self.difusiones.evento(ctx, *sub, datos),
            Suceso::Orden { codigo, datos } => self.difusiones.orden(ctx, *codigo, datos),
            _ => false,
        }
    }

    fn puente(&mut self, ctx: &mut Contexto, ficha: u32, s: SucesoPuente) {
        if self.difusiones.es(ficha) {
            self.difusiones.puente(ctx, ficha, s);
            return;
        }
        let Some((&clave, g)) = self.grupos.iter_mut().find(|(_, g)| g.tarjeta.es(ficha)) else { return };
        match g.tarjeta.puente(ctx, ficha, s) {
            Some(Orden::Cambio) => self.revisar(ctx, clave),
            Some(Orden::Volumen(v, silencio)) => {
                g.volumen = Some(((u16::from(v) * 255 / 100) as u8, silencio));
                ajustar_volumen(ctx, &self.miembros, g);
            }
            None => {}
        }
    }

    fn pedir(
        &mut self,
        ctx: &mut Contexto,
        _d: Direccion,
        datos: &[u8],
        _manijas: Vec<biblioteca::canal::ManijaRecibida>,
    ) -> Result<Vec<u8>, String> {
        let que = core::str::from_utf8(datos).map_err(|_| String::from("pedido que no es texto"))?;
        self.difusiones.pedir(ctx, que).map(String::into_bytes)
    }

    fn detalle(&self, d: Direccion) -> Option<String> {
        let m = self.miembros.get(&d).filter(|m| m.listo)?;
        let g = self.grupos.get(&self.grupo_de(d)?)?;
        let mut t = String::from("LE Audio");
        if m.sirk.is_some() {
            t.push_str(&format!(", conjunto de {} conectados", g.miembros.len()));
        }
        for p in &g.tarjeta.puntos {
            t.push_str(&format!("; {} {} Hz", if p.entrada { "micrófono" } else { "salida" }, p.frecuencia));
        }
        if let Some(f) = g.flujo.detalle() {
            t.push_str(&format!("; {f}"));
        }
        Some(t)
    }

    fn plazo(&self) -> Option<i64> {
        self.grupos.values().filter_map(|g| g.flujo.plazo()).chain(self.difusiones.plazo()).min()
    }

    fn tic(&mut self, ctx: &mut Contexto) {
        let claves: Vec<Clave> = self.grupos.keys().copied().collect();
        for c in claves {
            if let Some(g) = self.grupos.get_mut(&c) {
                g.flujo.tic(ctx, &mut self.miembros, &mut g.tarjeta);
            }
        }
        self.difusiones.tic(ctx);
    }
}
