//! Difusiones de audio (Auracast: BAP 1.0.2 y PBP 1.0.1). Emitir: anuncios
//! extendidos y periódicos con la BASE, un BIG estéreo y una tarjeta de
//! `sonido` propia. Escuchar: sincronizarse a los anuncios periódicos, después
//! al BIG, y que suene lo que llegue.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use bluetooth_pila::gap::Difusion;
use bluetooth_pila::iso::{EventoIso, Iso, ParamBig};
use puente_bluetooth::sonido::{Punto, clase};

use super::bap::{self, Ajuste, Bis, DERECHA, IZQUIERDA};
use super::tarjeta::{Orden, SALIDA, Tarjeta};
use crate::codecs::lc3::{self, Codificador, Decodificador};
use crate::perfil::{Contexto, SucesoPuente};
use crate::perfiles::audio::oyente::Oyente;

/// Órdenes HCI de anuncios extendidos y periódicos (volumen 4, parte E, 7.8).
const PARAMETROS_DE_ANUNCIO: u16 = 0x2036;
const DATOS_DE_ANUNCIO: u16 = 0x2037;
const ANUNCIAR: u16 = 0x2039;
const PARAMETROS_PERIODICOS: u16 = 0x203e;
const DATOS_PERIODICOS: u16 = 0x203f;
const ANUNCIO_PERIODICO: u16 = 0x2040;
const SINCRONIZAR: u16 = 0x2044;
const DEJAR_SINCRONIA: u16 = 0x2046;
/// Subeventos LE.
const SINCRONIA_ESTABLECIDA: u8 = 0x0e;
const INFORME_PERIODICO: u8 = 0x0f;
const SINCRONIA_PERDIDA: u8 = 0x10;
const BIG_PERDIDO: u8 = 0x1e;
const INFORME_BIG: u8 = 0x22;
/// El conjunto de anuncios de la difusión (el 0 es el de la pila).
const SERIE: u8 = 1;
const BIG_PROPIO: u8 = 1;
const BIG_AJENO: u8 = 2;
const EXPLORAR: i64 = 15_000_000_000;
const PLAZO_EMITIR: i64 = 5_000_000_000;
/// Lo que se espera a la sincronía (la orden da 10 s).
const PLAZO_ESCUCHAR: i64 = 15_000_000_000;
const TRAMA_NS: i64 = 10_000_000;
const ATRASO_MAXIMO: i64 = 50_000_000;
const TRANSPARENTE: [u8; 5] = [0x03, 0, 0, 0, 0];

struct Emisora {
    tarjeta: Tarjeta,
    ajuste: Ajuste,
    codificadores: Vec<Codificador>,
    /// Vacío hasta que el BIG existe.
    bis: Vec<u16>,
    secuencia: u16,
    proximo: i64,
    plazo: Option<i64>,
}

enum Fase {
    Sincronizando,
    Esperando,
    Escuchando,
}

struct Receptor {
    nombre: String,
    cifrada: bool,
    codigo: Option<[u8; 16]>,
    fase: Fase,
    plazo: Option<i64>,
    sincronia: Option<u16>,
    /// Trozos de un anuncio periódico.
    armando: Vec<u8>,
    base: Option<Vec<Vec<Bis>>>,
    /// El BIGInfo ya llegó: si va cifrado.
    info: Option<bool>,
    elegidos: Vec<Bis>,
    bis: Vec<u16>,
    decodificadores: Vec<Vec<Decodificador>>,
    frecuencia: u32,
    /// Izquierda y derecha, a la espera una de otra.
    colas: [VecDeque<i16>; 2],
}

#[derive(Default)]
pub struct Difusiones {
    vistas: BTreeMap<[u8; 3], Difusion>,
    explorando: Option<i64>,
    emisora: Option<Emisora>,
    receptor: Option<Receptor>,
}

fn nombre_visto(d: &Difusion) -> String {
    d.nombre.clone().unwrap_or_else(|| format!("{:02x}{:02x}{:02x}", d.id[2], d.id[1], d.id[0]))
}

/// Separa `clave=…` (el código de difusión) del resto del texto.
fn con_clave(texto: &str) -> Result<(String, Option<[u8; 16]>), String> {
    let mut resto = Vec::new();
    let mut codigo = None;
    for palabra in texto.split_whitespace() {
        match palabra.strip_prefix("clave=") {
            Some(c) => {
                if !(4..=16).contains(&c.len()) {
                    return Err(String::from("la clave de una difusión tiene de 4 a 16 bytes"));
                }
                let mut b = [0u8; 16];
                b[..c.len()].copy_from_slice(c.as_bytes());
                codigo = Some(b);
            }
            None => resto.push(palabra),
        }
    }
    Ok((resto.join(" "), codigo))
}

impl Difusiones {
    pub fn es(&self, ficha: u32) -> bool {
        self.emisora.as_ref().is_some_and(|e| e.tarjeta.es(ficha))
    }

    pub fn plazo(&self) -> Option<i64> {
        let emisora = self.emisora.as_ref().and_then(|e| e.plazo.or((!e.bis.is_empty()).then_some(e.proximo)));
        [self.explorando, emisora, self.receptor.as_ref().and_then(|r| r.plazo)].into_iter().flatten().min()
    }

    pub fn pedir(&mut self, ctx: &mut Contexto, que: &str) -> Result<String, String> {
        let (verbo, resto) = que.split_once(' ').unwrap_or((que, ""));
        match verbo {
            "difundir" => self.difundir(ctx, resto),
            "escuchar" => self.escuchar(ctx, resto),
            "parar" => {
                self.parar(ctx);
                Ok(String::from("sin difusión"))
            }
            "difusiones" | "" => {
                ctx.pila.buscar(true);
                self.explorando = Some(ctx.ahora.saturating_add(EXPLORAR));
                let mut t = String::from("buscando difusiones; vistas hasta ahora:");
                for d in self.vistas.values() {
                    let cifrada = if d.cifrada { ", pide clave" } else { "" };
                    t.push_str(&format!("\n  {} ({} dBm{cifrada})", nombre_visto(d), d.rssi));
                }
                if self.vistas.is_empty() {
                    t.push_str(" ninguna (vuelva a preguntar en unos segundos)");
                }
                if let Some(r) = &self.receptor {
                    t.push_str(&format!("\nescuchando «{}»", r.nombre));
                }
                if self.emisora.is_some() {
                    t.push_str("\nemitiendo una difusión propia");
                }
                Ok(t)
            }
            _ => Err(String::from("difusiones | difundir [alta] [clave=…] [nombre] | escuchar <nombre> [clave=…] | parar")),
        }
    }

    pub fn visto(&mut self, ctx: &mut Contexto, d: &Difusion) {
        if self.vistas.insert(d.id, d.clone()).is_none() && self.explorando.is_some() {
            ctx.avisos.push(format!("difusión de audio: «{}»", nombre_visto(d)));
        }
    }

    // ----- Emitir -----

    fn difundir(&mut self, ctx: &mut Contexto, resto: &str) -> Result<String, String> {
        let info = ctx.pila.info();
        if !info.emite_big() || !info.anuncios_extendidos() {
            return Err(String::from("este controlador Bluetooth no puede emitir difusiones de audio"));
        }
        let phy_2m = info.phy_2m();
        let (mut texto, codigo) = con_clave(resto)?;
        let alta = texto == "alta" || texto.starts_with("alta ");
        if alta {
            texto = String::from(texto.strip_prefix("alta").unwrap_or("").trim_start());
        }
        let mut nombre: String = if texto.is_empty() { String::from("Nuvarok") } else { texto };
        nombre = nombre.chars().take(32).collect();
        if nombre.chars().count() < 4 {
            return Err(String::from("el nombre de una difusión tiene de 4 a 32 letras"));
        }
        self.parar(ctx);
        // 48_4_2 con calidad alta; 24_2_2, que todo receptor admite, si no.
        let ajuste = if alta { Ajuste { frecuencia: 48_000, octetos: 120 } } else { Ajuste { frecuencia: 24_000, octetos: 60 } };
        let codificadores: Option<Vec<Codificador>> = (0..2).map(|_| Codificador::nuevo(ajuste.frecuencia)).collect();
        let codificadores = codificadores.ok_or_else(|| String::from("frecuencia sin códec"))?;

        // Anuncio extendido: ni conectable ni explorable, cada 100 a 150 ms.
        let secundaria = if phy_2m { 2 } else { 1 };
        let mut p = Vec::from([SERIE, 0, 0, 0xa0, 0, 0, 0xf0, 0, 0, 7, 0, 0]);
        p.extend_from_slice(&[0; 6]);
        p.extend_from_slice(&[0, 0x7f, 1, 0, secundaria, SERIE, 0]);
        ctx.pila.orden(PARAMETROS_DE_ANUNCIO, &p);
        let id = (ctx.ahora as u64 ^ (ctx.ahora as u64 >> 24)).to_le_bytes();
        let mut datos = Vec::new();
        bap::datos_de_servicio(&mut datos, 0x1852, &id[..3]);
        // Anuncio público: cifrada, calidad estándar o alta, sin metadatos.
        let rasgos = u8::from(codigo.is_some()) | if alta { 4 } else { 2 };
        bap::datos_de_servicio(&mut datos, 0x1856, &[rasgos, 0]);
        bap::poner_ltv(&mut datos, 0x30, nombre.as_bytes());
        let mut cuerpo = Vec::from([SERIE, 3, 1, datos.len() as u8]);
        cuerpo.extend(datos);
        ctx.pila.orden(DATOS_DE_ANUNCIO, &cuerpo);

        // Anuncios periódicos cada 100 ms con la BASE.
        ctx.pila.orden(PARAMETROS_PERIODICOS, &[SERIE, 80, 0, 80, 0, 0, 0]);
        let mut base = Vec::new();
        bap::datos_de_servicio(&mut base, 0x1851, &bap::armar_base(ajuste));
        let mut cuerpo = Vec::from([SERIE, 3, base.len() as u8]);
        cuerpo.extend(base);
        ctx.pila.orden(DATOS_PERIODICOS, &cuerpo);
        ctx.pila.orden(ANUNCIO_PERIODICO, &[1, SERIE]);
        ctx.pila.orden(ANUNCIAR, &[1, 1, SERIE, 0, 0, 0]);

        let q = bap::calidad_de_difusion(ajuste);
        let parametros = ParamBig {
            big: BIG_PROPIO,
            anuncio: SERIE,
            cuantos: 2,
            intervalo: 10_000,
            sdu: ajuste.octetos,
            latencia: q.latencia_ms,
            reenvios: q.reenvios,
            phy: if phy_2m { 2 } else { 1 },
            empaquetado: 0,
            tramado: 0,
            codigo,
        };
        let (iso, hci) = ctx.pila.isocronos();
        iso.crear_big(hci, &parametros);

        let mut tarjeta = Tarjeta::nueva(String::from("bluetooth:difusion"));
        let punto = Punto {
            id: SALIDA,
            entrada: false,
            clase: clase::ALTAVOZ,
            nombre: format!("Difusión «{nombre}»"),
            frecuencia: ajuste.frecuencia,
            canales: 2,
            latencia_us: bap::RETARDO_US + u32::from(q.latencia_ms) * 1000,
            volumen_propio: false,
            detalle: String::from("Auracast, LC3"),
        };
        tarjeta.actualizar(ctx, "le-audio", Vec::from([punto]));
        self.emisora = Some(Emisora {
            tarjeta,
            ajuste,
            codificadores,
            bis: Vec::new(),
            secuencia: 0,
            proximo: 0,
            plazo: Some(ctx.ahora.saturating_add(PLAZO_EMITIR)),
        });
        Ok(format!("difundiendo «{nombre}»: elíjala como salida de sonido"))
    }

    fn dejar_de_emitir(&mut self, ctx: &mut Contexto) {
        let Some(mut e) = self.emisora.take() else { return };
        let (iso, hci) = ctx.pila.isocronos();
        // Motivo 0x16: la termina quien la emite.
        iso.terminar_big(hci, BIG_PROPIO, 0x16);
        for &b in &e.bis {
            iso.olvidar(hci, b);
        }
        ctx.pila.orden(ANUNCIO_PERIODICO, &[0, SERIE]);
        ctx.pila.orden(ANUNCIAR, &[0, 1, SERIE, 0, 0, 0]);
        e.tarjeta.retirar(ctx);
    }

    fn fallo_al_emitir(&mut self, ctx: &mut Contexto, texto: &str) {
        ctx.avisos.push(format!("difusión: {texto}"));
        if let Some(e) = &mut self.emisora {
            e.tarjeta.averia(ctx, texto);
        }
        self.dejar_de_emitir(ctx);
    }

    pub fn puente(&mut self, ctx: &mut Contexto, ficha: u32, s: SucesoPuente) {
        let Some(e) = &mut self.emisora else { return };
        // El volumen lo aplica `sonido`; empezar y parar no cambian la emisión.
        match e.tarjeta.puente(ctx, ficha, s) {
            Some(Orden::Cambio | Orden::Volumen(..)) | None => {}
        }
    }

    // ----- Escuchar -----

    fn escuchar(&mut self, ctx: &mut Contexto, resto: &str) -> Result<String, String> {
        let info = ctx.pila.info();
        if !info.recibe_big() || !info.busqueda_extendida() {
            return Err(String::from("este controlador Bluetooth no puede recibir difusiones de audio"));
        }
        let (texto, codigo) = con_clave(resto)?;
        let buscado = texto.to_lowercase();
        let d = self
            .vistas
            .values()
            .find(|d| !buscado.is_empty() && nombre_visto(d).to_lowercase().contains(&buscado))
            .cloned()
            .ok_or_else(|| String::from("no se ha visto esa difusión: pida «difusiones» primero"))?;
        if d.cifrada && codigo.is_none() {
            return Err(String::from("esa difusión va cifrada: agregue clave=…"));
        }
        self.dejar_de_escuchar(ctx);
        // La sincronía solo se logra mientras se explora.
        ctx.pila.buscar(true);
        self.explorando = Some(ctx.ahora.saturating_add(PLAZO_ESCUCHAR));
        // Sin filtros, plazo de 10 s, sin CTE.
        let mut p = Vec::from([0, d.serie, d.tipo & 1]);
        p.extend_from_slice(&d.direccion);
        p.extend_from_slice(&[0, 0, 0xe8, 0x03, 0]);
        ctx.pila.orden(SINCRONIZAR, &p);
        let nombre = nombre_visto(&d);
        let r = format!("sintonizando «{nombre}»");
        self.receptor = Some(Receptor {
            nombre,
            cifrada: d.cifrada,
            codigo,
            fase: Fase::Sincronizando,
            plazo: Some(ctx.ahora.saturating_add(PLAZO_ESCUCHAR)),
            sincronia: None,
            armando: Vec::new(),
            base: None,
            info: None,
            elegidos: Vec::new(),
            bis: Vec::new(),
            decodificadores: Vec::new(),
            frecuencia: 0,
            colas: Default::default(),
        });
        Ok(r)
    }

    fn dejar_de_escuchar(&mut self, ctx: &mut Contexto) {
        let Some(r) = self.receptor.take() else { return };
        let (iso, hci) = ctx.pila.isocronos();
        if !r.bis.is_empty() || matches!(r.fase, Fase::Esperando) {
            Iso::dejar_big(hci, BIG_AJENO);
        }
        for &b in &r.bis {
            iso.olvidar(hci, b);
        }
        if let Some(s) = r.sincronia {
            ctx.pila.orden(DEJAR_SINCRONIA, &s.to_le_bytes());
        }
    }

    fn fallo_al_escuchar(&mut self, ctx: &mut Contexto, texto: &str) {
        if let Some(r) = &self.receptor {
            ctx.avisos.push(format!("«{}»: {texto}", r.nombre));
        }
        self.dejar_de_escuchar(ctx);
    }

    pub fn parar(&mut self, ctx: &mut Contexto) {
        self.dejar_de_emitir(ctx);
        self.dejar_de_escuchar(ctx);
    }

    /// Con la BASE y el BIGInfo, pide el BIG.
    fn sincronizar_big(&mut self, ctx: &mut Contexto) {
        let Some(r) = &mut self.receptor else { return };
        if !matches!(r.fase, Fase::Sincronizando) {
            return;
        }
        let (Some(base), Some(cifrada), Some(sincronia)) = (&r.base, r.info, r.sincronia) else { return };
        if (cifrada || r.cifrada) && r.codigo.is_none() {
            self.fallo_al_escuchar(ctx, "va cifrada: hace falta su clave");
            return;
        }
        let sirve = |b: &&Bis| {
            lc3::muestras(b.config.frecuencia).is_some()
                && b.config.diez_ms
                && (lc3::BYTES_MIN..=lc3::BYTES_MAX).contains(&usize::from(b.config.octetos))
                && (1..=2).contains(&b.config.canales())
                && (1..=4).contains(&b.config.bloques)
        };
        let Some(grupo) = base.iter().find(|g| g.iter().any(|b| sirve(&b))) else {
            self.fallo_al_escuchar(ctx, "ninguno de sus flujos es LC3 de 10 ms");
            return;
        };
        let usables: Vec<Bis> = grupo.iter().filter(sirve).copied().collect();
        let de = |lugar: u32| usables.iter().find(|b| b.config.lugar == lugar).copied();
        let elegidos: Vec<Bis> = match (de(IZQUIERDA), de(DERECHA)) {
            (Some(i), Some(d)) => Vec::from([i, d]),
            _ => usables.iter().take(1).copied().collect(),
        };
        r.frecuencia = elegidos.first().map_or(0, |b| b.config.frecuencia);
        r.elegidos = elegidos;
        r.fase = Fase::Esperando;
        r.plazo = Some(ctx.ahora.saturating_add(PLAZO_ESCUCHAR));
        let indices: Vec<u8> = r.elegidos.iter().map(|b| b.indice).collect();
        let codigo = r.codigo.filter(|_| cifrada);
        let (_, hci) = ctx.pila.isocronos();
        // Se da por perdido tras 1 s sin paquetes.
        Iso::sincronizar_big(hci, BIG_AJENO, sincronia, codigo, 100, &indices);
    }

    /// Un anuncio periódico entero: se busca la BASE.
    fn anuncio_periodico(&mut self, datos: &[u8]) {
        let Some(r) = &mut self.receptor else { return };
        let base = bap::ltv(datos).find_map(|(tipo, v)| match v {
            [0x51, 0x18, resto @ ..] if tipo == 0x16 => bap::leer_base(resto),
            _ => None,
        });
        if let Some((_, grupos)) = base {
            r.base = Some(grupos);
        }
    }

    pub fn evento(&mut self, ctx: &mut Contexto, sub: u8, datos: &[u8]) -> bool {
        match sub {
            SINCRONIA_ESTABLECIDA => {
                let Some(r) = &mut self.receptor else { return false };
                let [estado, a, b, ..] = *datos else { return true };
                if estado != 0 {
                    let t = format!("no se logró la sincronía (estado {estado:#04x})");
                    self.fallo_al_escuchar(ctx, &t);
                } else {
                    r.sincronia = Some(u16::from_le_bytes([a, b]) & 0x0fff);
                }
                true
            }
            INFORME_PERIODICO => {
                // Sincronía, potencia, señal, CTE, estado de los datos y largo.
                let Some((cabeza, resto)) = datos.split_first_chunk::<7>() else { return true };
                let Some(r) = &mut self.receptor else { return false };
                if !matches!(r.fase, Fase::Sincronizando) {
                    return true;
                }
                let trozo = resto.get(..usize::from(cabeza[6])).unwrap_or(resto);
                if r.armando.len() + trozo.len() <= 2048 {
                    r.armando.extend_from_slice(trozo);
                }
                match cabeza[5] {
                    // Sigue en el próximo informe.
                    1 => {}
                    0 => {
                        let entero = core::mem::take(&mut r.armando);
                        self.anuncio_periodico(&entero);
                        self.sincronizar_big(ctx);
                    }
                    _ => r.armando.clear(),
                }
                true
            }
            INFORME_BIG => {
                let Some(r) = &mut self.receptor else { return false };
                r.info = Some(datos.get(18) == Some(&1));
                self.sincronizar_big(ctx);
                true
            }
            SINCRONIA_PERDIDA => {
                // Con el BIG ya sincronizado, los anuncios no hacen falta.
                if self.receptor.as_ref().is_some_and(|r| !matches!(r.fase, Fase::Escuchando)) {
                    self.fallo_al_escuchar(ctx, "se perdió la señal");
                }
                true
            }
            BIG_PERDIDO => {
                if datos.first() != Some(&BIG_AJENO) {
                    return false;
                }
                self.fallo_al_escuchar(ctx, "la difusión terminó o quedó fuera de alcance");
                true
            }
            _ => false,
        }
    }

    pub fn orden(&mut self, ctx: &mut Contexto, codigo: u16, datos: &[u8]) -> bool {
        let estado = datos.first().copied().unwrap_or(0);
        match codigo {
            PARAMETROS_DE_ANUNCIO | DATOS_DE_ANUNCIO | ANUNCIAR | PARAMETROS_PERIODICOS | DATOS_PERIODICOS
            | ANUNCIO_PERIODICO => {
                if estado != 0 && self.emisora.is_some() {
                    let t = format!("el controlador rechazó la orden {codigo:#06x} (estado {estado:#04x})");
                    self.fallo_al_emitir(ctx, &t);
                }
                true
            }
            SINCRONIZAR | DEJAR_SINCRONIA => {
                if estado != 0 && codigo == SINCRONIZAR {
                    let t = format!("el controlador rechazó la sincronía (estado {estado:#04x})");
                    self.fallo_al_escuchar(ctx, &t);
                }
                true
            }
            _ => false,
        }
    }

    pub fn iso(&mut self, ctx: &mut Contexto, e: &EventoIso, oyente: Option<&Oyente>) -> bool {
        match e {
            EventoIso::Difundiendo { big, bis } if *big == BIG_PROPIO => {
                let Some(em) = &mut self.emisora else { return true };
                let (_, hci) = ctx.pila.isocronos();
                for &b in bis {
                    Iso::ruta(hci, b, false, TRANSPARENTE, 0, &[]);
                }
                em.bis = bis.clone();
                em.plazo = None;
                em.proximo = ctx.ahora;
                true
            }
            EventoIso::Sincronizado { big, bis } if *big == BIG_AJENO => {
                let Some(r) = &mut self.receptor else { return true };
                r.bis = bis.clone();
                r.decodificadores = r
                    .elegidos
                    .iter()
                    .map(|b| (0..b.config.canales()).filter_map(|_| Decodificador::nuevo(b.config.frecuencia)).collect())
                    .collect();
                r.fase = Fase::Escuchando;
                r.plazo = None;
                let (_, hci) = ctx.pila.isocronos();
                for &b in bis {
                    Iso::ruta(hci, b, true, TRANSPARENTE, 0, &[]);
                }
                ctx.avisos.push(format!("escuchando «{}»", r.nombre));
                ctx.pila.buscar(false);
                self.explorando = None;
                true
            }
            EventoIso::Sdu { enlace, estado, datos, .. } => self.recibido(*enlace, *estado, datos, oyente),
            EventoIso::Fallo { que, estado } => {
                let t = format!("no se pudo {que} (estado {estado:#04x})");
                if self.emisora.as_ref().is_some_and(|e| e.bis.is_empty()) {
                    self.fallo_al_emitir(ctx, &t);
                    true
                } else if self.receptor.as_ref().is_some_and(|r| matches!(r.fase, Fase::Esperando)) {
                    self.fallo_al_escuchar(ctx, &t);
                    true
                } else {
                    false
                }
            }
            _ => false,
        }
    }

    fn recibido(&mut self, enlace: u16, estado: u8, datos: &[u8], oyente: Option<&Oyente>) -> bool {
        let Some(r) = &mut self.receptor else { return false };
        let Some(i) = r.bis.iter().position(|&b| b == enlace) else { return false };
        let (Some(bis), Some(decs)) = (r.elegidos.get(i).copied(), r.decodificadores.get_mut(i)) else { return true };
        let octetos = usize::from(bis.config.octetos);
        let canales = bis.config.canales();
        let bloques = usize::from(bis.config.bloques);
        let entero = estado == 0 && datos.len() == octetos * canales * bloques;
        for bloque in 0..bloques {
            for (c, dec) in decs.iter_mut().enumerate() {
                let mut pcm = alloc::vec![0i16; dec.muestras()];
                let desde = (bloque * canales + c) * octetos;
                let trama = datos.get(desde..desde + octetos).filter(|_| entero);
                dec.decodificar(trama, &mut pcm);
                // Dos canales van en orden; uno solo, a su lado o a los dos.
                let lados: &[usize] = match (canales, c, bis.config.lugar) {
                    (2, 0, _) => &[0],
                    (2, _, _) => &[1],
                    (_, _, IZQUIERDA) if r.bis.len() == 2 => &[0],
                    (_, _, DERECHA) if r.bis.len() == 2 => &[1],
                    _ => &[0, 1],
                };
                for &l in lados {
                    r.colas[l].extend(&pcm);
                }
            }
        }
        let n = r.frecuencia as usize / 100;
        while n > 0 && r.colas.iter().all(|c| c.len() >= n) {
            let [izq, der] = &mut r.colas;
            let pcm: Vec<i16> = izq.drain(..n).zip(der.drain(..n)).flat_map(|(a, b)| [a, b]).collect();
            if let Some(o) = oyente {
                o.sonar(r.frecuencia, 2, &pcm);
            }
        }
        // Si un lado se quedó atrás, no se acumula.
        if r.colas.iter().any(|c| c.len() > 10 * n) {
            r.colas.iter_mut().for_each(VecDeque::clear);
        }
        true
    }

    pub fn tic(&mut self, ctx: &mut Contexto) {
        if self.explorando.is_some_and(|t| ctx.ahora >= t) {
            self.explorando = None;
            ctx.pila.buscar(false);
        }
        if self.receptor.as_ref().is_some_and(|r| r.plazo.is_some_and(|t| ctx.ahora >= t)) {
            self.fallo_al_escuchar(ctx, "no respondió a tiempo");
        }
        if self.emisora.as_ref().is_some_and(|e| e.plazo.is_some_and(|t| ctx.ahora >= t)) {
            self.fallo_al_emitir(ctx, "el controlador no creó el grupo de difusión");
        }
        let Some(e) = self.emisora.as_mut().filter(|e| !e.bis.is_empty()) else { return };
        if ctx.ahora.saturating_sub(e.proximo) > ATRASO_MAXIMO {
            e.proximo = ctx.ahora;
        }
        let cuadros = e.ajuste.frecuencia as usize / 100;
        let mut mandadas = false;
        while ctx.ahora >= e.proximo {
            // Sin nada que reproducir se emite silencio.
            let pcm = e.tarjeta.tomar(cuadros, 2);
            for (c, (cod, &bis)) in e.codificadores.iter_mut().zip(&e.bis).enumerate() {
                let canal: Vec<i16> = pcm.iter().skip(c).step_by(2).copied().collect();
                let mut trama = alloc::vec![0; usize::from(e.ajuste.octetos)];
                cod.codificar(&canal, &mut trama);
                ctx.pila.iso_enviar(bis, e.secuencia, &trama);
            }
            e.secuencia = e.secuencia.wrapping_add(1);
            e.proximo = e.proximo.saturating_add(TRAMA_NS);
            mandadas = true;
        }
        if mandadas {
            e.tarjeta.posiciones(ctx);
        }
    }
}
