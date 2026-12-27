//! Audio por Bluetooth: cada aparato con A2DP o HFP se publica como una tarjeta
//! de la familia `sonido` (bus `bluetooth`). Aquí se codifica y decodifica; el
//! módulo `ctl-sonido-bluetooth` solo mueve PCM por el puente. Las teclas de
//! AVRCP salen como un aparato HID de consumo.

mod a2dp;
mod avdtp;
mod avrcp;
mod oyente;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use administrador::{AparatoPublicado, BusAparato};
use biblioteca::Canal;
use bluetooth_pila::Suceso;
use bluetooth_pila::datos::{Direccion, Lector, Uuid};
use bluetooth_pila::sdp::{Elemento, Registro};
use controlador::Identidad;
use puente_bluetooth::sonido::{Punto, clase};
use puente_bluetooth::{MAX_DATOS, Mensaje, hid, respuesta, sonido as puente};

use self::a2dp::{A2dp, Novedad};
use self::avrcp::{Avrcp, TECLAS};
use self::oyente::Oyente;
use crate::perfil::{Contexto, Perfil, SucesoPuente};
use crate::perfiles::registros;

const FUENTE_DE_AUDIO: u16 = 0x110a;
const RECEPTOR_DE_AUDIO: u16 = 0x110b;
const CONTROLADO: u16 = 0x110c;
const CONTROLADOR: u16 = 0x110e;
const CARACTERISTICAS: u16 = 0x0311;
/// Puntos de la tarjeta.
const SALIDA_A2DP: u32 = 1;
const ENTRADA_A2DP: u32 = 2;
/// Lo que se espera a que el otro abra los canales antes de abrirlos aquí.
const ESPERA_APERTURA: i64 = 2_000_000_000;
const LATENCIA_POR_OMISION_US: u32 = 150_000;
const ADELANTO_US: u32 = 100_000;

/// Los usos de consumo (HID Usage Tables) en el orden de `TECLAS`: reproducir,
/// parar, pausa, siguiente, anterior, avanzar, retroceder, subir, bajar y
/// silencio.
const USOS: [u8; 10] = [0xb0, 0xb7, 0xb1, 0xb5, 0xb6, 0xb3, 0xb4, 0xe9, 0xea, 0xe2];

/// El descriptor de informes del mando: un bit por tecla.
fn descriptor_mando() -> Vec<u8> {
    // Página de consumo, colección de aplicación, bits de 0 a 1.
    let mut d = Vec::from([0x05, 0x0c, 0x09, 0x01, 0xa1, 0x01, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, TECLAS.len() as u8]);
    for u in USOS {
        d.extend_from_slice(&[0x09, u]);
    }
    // Entrada variable y relleno hasta 16 bits.
    d.extend_from_slice(&[0x81, 0x02, 0x95, 16 - TECLAS.len() as u8, 0x81, 0x03, 0xc0]);
    d
}

/// Un flujo que abrió el módulo.
struct Flujo {
    punto: u32,
    corriendo: bool,
    /// Al abrirlo, para contar desde cero.
    base_consumidas: u64,
    base_vacios: u64,
}

#[derive(Default)]
struct Mando {
    ficha: Option<u32>,
    abierta: bool,
}

#[derive(Default)]
struct Aparato {
    a2dp: A2dp,
    avrcp: Avrcp,
    receptor: bool,
    fuente: bool,
    control: bool,
    abrir_en: Option<i64>,
    tarjeta: Option<u32>,
    abierta: bool,
    flujos: BTreeMap<u32, Flujo>,
    mando: Mando,
    /// Volumen que puso el teléfono (0..=127).
    volumen_remoto: Option<u8>,
    /// Lo último que se le dijo al módulo.
    puntos: Vec<Punto>,
}

#[derive(Default)]
pub struct Audio {
    aparatos: BTreeMap<Direccion, Aparato>,
    oyente: Option<Oyente>,
}

fn nombre_de(ctx: &Contexto, d: Direccion) -> String {
    ctx.pila
        .vinculos()
        .buscar(d)
        .map(|v| v.nombre.clone())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| format!("audio {d}"))
}

impl Aparato {
    fn puntos_ahora(&self, nombre: &str) -> Vec<Punto> {
        let mut v = Vec::new();
        let latencia = if self.a2dp.retardo_us > 0 { self.a2dp.retardo_us } else { LATENCIA_POR_OMISION_US };
        if let Some(p) = self.a2dp.salida() {
            v.push(Punto {
                id: SALIDA_A2DP,
                entrada: false,
                clase: clase::AURICULARES,
                nombre: format!("{nombre} (música)"),
                frecuencia: p.frecuencia,
                canales: p.canales() as u8,
                latencia_us: latencia,
                volumen_propio: self.avrcp.volumen_absoluto,
                detalle: format!("A2DP, SBC, bitpool {}", p.bitpool),
            });
        }
        if let Some(p) = self.a2dp.entrada() {
            v.push(Punto {
                id: ENTRADA_A2DP,
                entrada: true,
                clase: clase::LINEA,
                nombre: format!("Audio de {nombre}"),
                frecuencia: p.frecuencia,
                canales: p.canales() as u8,
                latencia_us: LATENCIA_POR_OMISION_US,
                volumen_propio: false,
                detalle: String::from("A2DP, SBC (receptor)"),
            });
        }
        v
    }

    /// Publica la tarjeta al haber puntos y dice sus cambios.
    fn actualizar(&mut self, ctx: &mut Contexto, d: Direccion) {
        let puntos = self.puntos_ahora(&nombre_de(ctx, d));
        if self.tarjeta.is_none() && !puntos.is_empty() {
            let aparato = AparatoPublicado::nuevo(
                BusAparato::Bluetooth,
                Identidad::otro(puente::BUS, &[puente::ID]),
                &format!("bluetooth:{d}/audio"),
                "audio",
            );
            self.tarjeta = Some(ctx.puentes.publicar("audio", aparato));
        }
        if puntos != self.puntos {
            self.puntos = puntos;
            self.decir_puntos(ctx);
        }
    }

    fn decir_puntos(&self, ctx: &mut Contexto) {
        if let Some(f) = self.tarjeta
            && self.abierta
        {
            let mut m = Mensaje::nuevo(puente::aviso::PUNTOS).u8(self.puntos.len() as u8);
            for p in &self.puntos {
                m = p.escribir(m);
            }
            ctx.puentes.enviar(f, m.0);
        }
    }

    fn novedades(&mut self, ctx: &mut Contexto, d: Direccion, oyente: Option<&Oyente>, lista: Vec<Novedad>) {
        for n in lista {
            match n {
                Novedad::Puntos => self.actualizar(ctx, d),
                Novedad::Recibido(mut pcm, frecuencia, canales) => {
                    if let Some(v) = self.volumen_remoto {
                        for m in &mut pcm {
                            *m = (i32::from(*m) * i32::from(v) / 127) as i16;
                        }
                    }
                    self.capturar(ctx, ENTRADA_A2DP, &pcm);
                    // Si nadie lo está grabando, suena.
                    if !self.flujos.values().any(|f| f.punto == ENTRADA_A2DP && f.corriendo)
                        && let Some(o) = oyente
                    {
                        o.sonar(frecuencia, canales, &pcm);
                    }
                }
                Novedad::Averia(t) => {
                    ctx.avisos.push(format!("{}: {t}", nombre_de(ctx, d)));
                    let Some(f) = self.tarjeta else { continue };
                    for (&flujo, x) in &mut self.flujos {
                        if x.punto == SALIDA_A2DP {
                            x.corriendo = false;
                            ctx.puentes.enviar(f, Mensaje::nuevo(puente::aviso::AVERIA).u32(flujo).texto(&t).0);
                        }
                    }
                }
            }
        }
    }

    /// PCM capturado hacia los flujos que corren en ese punto.
    fn capturar(&self, ctx: &mut Contexto, punto: u32, pcm: &[i16]) {
        let Some(f) = self.tarjeta else { return };
        for (&flujo, _) in self.flujos.iter().filter(|(_, x)| x.punto == punto && x.corriendo) {
            for parte in pcm.chunks(MAX_DATOS / 2) {
                let bytes: Vec<u8> = parte.iter().flat_map(|m| m.to_le_bytes()).collect();
                ctx.puentes.enviar(f, Mensaje::nuevo(puente::aviso::CAPTURA).u32(flujo).resto(&bytes).0);
            }
        }
    }

    /// Cuánto va de cada reproducción.
    fn posiciones(&self, ctx: &mut Contexto) {
        let (Some(f), Some(p)) = (self.tarjeta, self.a2dp.salida()) else { return };
        let cuadro = p.canales() as u64 * 2;
        for (&flujo, x) in self.flujos.iter().filter(|(_, x)| x.punto == SALIDA_A2DP && x.corriendo) {
            let m = Mensaje::nuevo(puente::aviso::POSICION)
                .u32(flujo)
                .u64(self.a2dp.consumidas.saturating_sub(x.base_consumidas).saturating_mul(cuadro))
                .u64(self.a2dp.vacios.saturating_sub(x.base_vacios));
            ctx.puentes.enviar(f, m.0);
        }
    }

    fn arrancar(&mut self, ctx: &mut Contexto, flujo: u32, corriendo: bool) -> Result<Vec<u8>, &'static str> {
        let x = self.flujos.get_mut(&flujo).ok_or("ese flujo no está abierto")?;
        x.corriendo = corriendo;
        let punto = x.punto;
        if punto == SALIDA_A2DP {
            let otro = self.flujos.values().any(|f| f.punto == punto && f.corriendo);
            if corriendo {
                self.a2dp.empezar(ctx);
            } else if !otro {
                self.a2dp.parar(ctx);
            }
            self.avrcp.reproduccion(ctx, corriendo || otro);
        }
        Ok(Vec::new())
    }

    /// Un pedido del módulo de sonido.
    fn pedido(&mut self, ctx: &mut Contexto, op: u32, l: &mut Lector) -> Result<Vec<u8>, &'static str> {
        let corto = "pedido cortado";
        match op {
            puente::pedido::ABRIR => {
                let (flujo, punto, frecuencia, bits, canales) =
                    (l.u32().ok_or(corto)?, l.u32().ok_or(corto)?, l.u32().ok_or(corto)?, l.u8().ok_or(corto)?, l.u8().ok_or(corto)?);
                let p = self.puntos.iter().find(|p| p.id == punto).ok_or("ese punto ya no existe")?;
                if p.frecuencia != frecuencia || p.canales != canales || bits != 16 {
                    return Err("formato que el aparato no admite");
                }
                let latencia = p.latencia_us;
                self.flujos.insert(
                    flujo,
                    Flujo { punto, corriendo: false, base_consumidas: self.a2dp.consumidas, base_vacios: self.a2dp.vacios },
                );
                Ok(Mensaje::default().u32(ADELANTO_US).u32(latencia).0)
            }
            puente::pedido::DATOS => {
                let flujo = l.u32().ok_or(corto)?;
                if self.flujos.get(&flujo).is_some_and(|x| x.punto == SALIDA_A2DP) {
                    self.a2dp.escribir(l.resto().chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])));
                }
                Ok(Vec::new())
            }
            puente::pedido::INICIAR | puente::pedido::DETENER => {
                let flujo = l.u32().ok_or(corto)?;
                self.arrancar(ctx, flujo, op == puente::pedido::INICIAR)
            }
            puente::pedido::CERRAR => {
                let flujo = l.u32().ok_or(corto)?;
                let r = self.arrancar(ctx, flujo, false);
                self.flujos.remove(&flujo);
                r
            }
            puente::pedido::VOLUMEN => {
                let (punto, volumen, silencio) = (l.u32().ok_or(corto)?, l.u8().ok_or(corto)?, l.u8().ok_or(corto)?);
                if punto == SALIDA_A2DP && self.avrcp.volumen_absoluto {
                    let v = if silencio != 0 { 0 } else { (u32::from(volumen.min(100)) * 127 / 100) as u8 };
                    self.avrcp.poner_volumen(ctx, v);
                    return Ok(Vec::from([1]));
                }
                Ok(Vec::from([0]))
            }
            puente::pedido::SUSPENDER => {
                self.a2dp.parar(ctx);
                Ok(Vec::new())
            }
            puente::pedido::REANUDAR => {
                if self.flujos.values().any(|f| f.punto == SALIDA_A2DP && f.corriendo) {
                    self.a2dp.empezar(ctx);
                }
                Ok(Vec::new())
            }
            _ => Err("pedido desconocido"),
        }
    }

    fn mando(&mut self, ctx: &mut Contexto, d: Direccion) {
        if self.mando.ficha.is_none() {
            let aparato = AparatoPublicado::nuevo(
                BusAparato::Otro(hid::BUS),
                Identidad::otro(hid::BUS, &["hid"]),
                &format!("bluetooth:{d}/mando"),
                "hid",
            );
            self.mando.ficha = Some(ctx.puentes.publicar("audio", aparato));
        }
    }

    fn retirar(&mut self, ctx: &mut Contexto) {
        for f in [self.tarjeta.take(), self.mando.ficha.take()].into_iter().flatten() {
            ctx.puentes.retirar(f);
        }
    }
}

fn registros_propios() -> Vec<Registro> {
    let perfil = |clase: u16, version: u16| Some((Uuid::de16(clase), version));
    let avdtp = [Elemento::Uuid(Uuid::de16(0x0019)), Elemento::u16(0x0103)];
    let avctp = [Elemento::Uuid(Uuid::de16(0x0017)), Elemento::u16(0x0104)];
    let mut v = Vec::new();
    let mut con = |mut r: Registro, caracteristicas: u16| {
        r.0.insert(CARACTERISTICAS, Elemento::u16(caracteristicas));
        v.push(r);
    };
    let audio = |clase: u16, nombre: &str| {
        Registro::l2cap(&[Uuid::de16(clase)], a2dp::PSM, &avdtp, nombre, perfil(0x110d, 0x0103))
    };
    // Fuente: reproductor. Receptor: auriculares y altavoz.
    con(audio(FUENTE_DE_AUDIO, "Fuente de audio"), 0x0001);
    con(audio(RECEPTOR_DE_AUDIO, "Receptor de audio"), 0x0003);
    let control = |clases: &[Uuid], nombre: &str| Registro::l2cap(clases, avrcp::PSM, &avctp, nombre, perfil(CONTROLADOR, 0x0106));
    // Categorías 1 (reproductor) y 2 (amplificador).
    con(control(&[Uuid::de16(CONTROLADO)], "Control remoto (controlado)"), 0x0003);
    con(control(&[Uuid::de16(CONTROLADOR), Uuid::de16(0x110f)], "Control remoto (controlador)"), 0x0003);
    v
}

impl Audio {
    fn por_canal(&mut self, id: bluetooth_pila::l2cap::IdCanal) -> Option<(Direccion, &mut Aparato)> {
        self.aparatos.iter_mut().find(|(_, a)| a.a2dp.canal_de(id) || a.avrcp.canal == Some(id)).map(|(&d, a)| (d, a))
    }

    fn por_ficha(&mut self, ficha: u32) -> Option<(Direccion, &mut Aparato)> {
        self.aparatos
            .iter_mut()
            .find(|(_, a)| a.tarjeta == Some(ficha) || a.mando.ficha == Some(ficha))
            .map(|(&d, a)| (d, a))
    }
}

impl Perfil for Audio {
    fn nombre(&self) -> &'static str {
        "audio"
    }

    fn instalar(&mut self, ctx: &mut Contexto) {
        ctx.pila.escuchar(false, a2dp::PSM, a2dp::opciones());
        ctx.pila.escuchar(false, avrcp::PSM, avrcp::opciones());
        for r in registros_propios() {
            ctx.pila.publicar(r);
        }
    }

    fn salida_de_audio(&mut self, canal: &mut Option<Canal>) {
        if self.oyente.is_none()
            && let Some(c) = canal.take()
        {
            match Oyente::nuevo(c) {
                Ok(o) => self.oyente = Some(o),
                Err(t) => biblioteca::eprintln!("bluetooth: el audio de un teléfono no sonará: {t}"),
            }
        }
    }

    fn desconectado(&mut self, ctx: &mut Contexto, d: Direccion) {
        if let Some(mut a) = self.aparatos.remove(&d) {
            a.retirar(ctx);
        }
    }

    fn servicios(&mut self, ctx: &mut Contexto, d: Direccion, lista: &[Registro]) {
        // Solo cuentan los registros que de verdad llevan AVDTP o AVCTP.
        let l2cap = |clase| registros::de_clase(lista, clase).is_some_and(|r| registros::psm(r).is_some());
        let (receptor, fuente) = (l2cap(RECEPTOR_DE_AUDIO), l2cap(FUENTE_DE_AUDIO));
        if !receptor && !fuente {
            return;
        }
        let a = self.aparatos.entry(d).or_default();
        a.receptor = receptor;
        a.fuente = fuente;
        a.control = l2cap(CONTROLADO) || l2cap(CONTROLADOR);
        // Hacia un receptor se abre desde aquí; una fuente abre sola.
        if receptor && !a.a2dp.conectado() {
            a.abrir_en = Some(ctx.ahora.saturating_add(ESPERA_APERTURA));
        }
    }

    fn suceso(&mut self, ctx: &mut Contexto, s: &Suceso) -> bool {
        match s {
            Suceso::CanalAbierto { de, id, psm, entrante } if *psm == a2dp::PSM => {
                let a = self.aparatos.entry(*de).or_default();
                let n = a.a2dp.canal_abierto(ctx, *id, *entrante);
                a.novedades(ctx, *de, self.oyente.as_ref(), n);
                true
            }
            Suceso::CanalAbierto { de, id, psm, entrante } if *psm == avrcp::PSM => {
                let a = self.aparatos.entry(*de).or_default();
                a.avrcp.canal_abierto(ctx, *id, *entrante);
                // Un aparato que reproduce tiene teclas; un teléfono no las manda.
                if !a.fuente {
                    a.mando(ctx, *de);
                }
                true
            }
            Suceso::CanalDatos { id, datos } => {
                let oyente = self.oyente.as_ref();
                let Some((&d, a)) = self.aparatos.iter_mut().find(|(_, a)| a.a2dp.canal_de(*id) || a.avrcp.canal == Some(*id)) else {
                    return false;
                };
                if a.avrcp.canal == Some(*id) {
                    match a.avrcp.datos(ctx, datos) {
                        Some(avrcp::Novedad::Teclas(t)) => {
                            if let Some(f) = a.mando.ficha
                                && a.mando.abierta
                            {
                                ctx.puentes.enviar(f, Mensaje::nuevo(hid::aviso::INFORME).resto(&t.to_le_bytes()).0);
                            }
                        }
                        Some(avrcp::Novedad::Volumen(v)) => {
                            if a.fuente {
                                a.volumen_remoto = Some(v);
                            }
                            a.actualizar(ctx, d);
                        }
                        None => {}
                    }
                } else {
                    let n = a.a2dp.datos(ctx, d, *id, datos);
                    a.novedades(ctx, d, oyente, n);
                }
                true
            }
            Suceso::CanalCerrado { id, psm, motivo } if *psm == a2dp::PSM || *psm == avrcp::PSM => {
                let Some((d, a)) = self.por_canal(*id) else {
                    ctx.avisos.push(format!("audio: no se abrió un canal: {motivo}"));
                    return true;
                };
                if a.avrcp.canal == Some(*id) {
                    a.avrcp.cerrado();
                    a.actualizar(ctx, d);
                } else {
                    let n = a.a2dp.canal_cerrado(*id);
                    a.novedades(ctx, d, None, n);
                }
                true
            }
            _ => false,
        }
    }

    fn puente(&mut self, ctx: &mut Contexto, ficha: u32, s: SucesoPuente) {
        let Some((d, a)) = self.por_ficha(ficha) else { return };
        let es_mando = a.mando.ficha == Some(ficha);
        match s {
            SucesoPuente::Abierto if es_mando => {
                a.mando.abierta = true;
                let m = Mensaje::nuevo(hid::aviso::DESCRIPTOR)
                    .u16(0)
                    .u16(0)
                    .u16(0)
                    .texto(&nombre_de(ctx, d))
                    .bytes(&descriptor_mando());
                ctx.puentes.enviar(ficha, m.0);
            }
            SucesoPuente::Abierto => {
                a.abierta = true;
                a.decir_puntos(ctx);
            }
            SucesoPuente::Cerrado if es_mando => a.mando.abierta = false,
            SucesoPuente::Cerrado => {
                a.abierta = false;
                a.flujos.clear();
                a.a2dp.parar(ctx);
            }
            SucesoPuente::Fallo(t) => {
                ctx.avisos.push(format!("{}: no se pudo publicar su audio: {t}", nombre_de(ctx, d)));
                if es_mando {
                    a.mando.ficha = None;
                } else {
                    a.tarjeta = None;
                    a.puntos.clear();
                }
            }
            SucesoPuente::Mensaje { id, datos } => {
                let mut l = Lector::nuevo(&datos);
                let Some(op) = l.u32() else { return };
                if es_mando {
                    // Un mando no tiene nada que pedir ni que dormir.
                    let vale = matches!(op, hid::pedido::SUSPENDER | hid::pedido::REANUDAR);
                    let r = if vale { Ok(&[][..]) } else { Err("un mando de audio no tiene ese informe") };
                    ctx.puentes.responder(ficha, id, respuesta(r));
                    return;
                }
                let r = a.pedido(ctx, op, &mut l);
                ctx.puentes.responder(ficha, id, respuesta(r.as_deref().map_err(|t| *t)));
            }
        }
    }

    fn detalle(&self, d: Direccion) -> Option<String> {
        let a = self.aparatos.get(&d)?;
        let mut partes: Vec<String> = a.puntos.iter().map(|p| format!("{} {} Hz", p.detalle, p.frecuencia)).collect();
        if a.avrcp.canal.is_some() {
            let v = if a.avrcp.volumen_absoluto { " con volumen absoluto" } else { "" };
            partes.push(format!("control remoto{v}"));
        }
        (!partes.is_empty()).then(|| format!("audio: {}", partes.join("; ")))
    }

    fn plazo(&self) -> Option<i64> {
        self.aparatos.values().flat_map(|a| [a.abrir_en, a.a2dp.plazo(), a.avrcp.plazo()]).flatten().min()
    }

    fn tic(&mut self, ctx: &mut Contexto) {
        for (&d, a) in &mut self.aparatos {
            if a.abrir_en.is_some_and(|t| ctx.ahora >= t) {
                a.abrir_en = None;
                if !a.a2dp.conectado() {
                    a.a2dp.abrir(ctx, d);
                }
                if a.control {
                    a.avrcp.abrir(ctx, d);
                }
            }
            a.avrcp.tic(ctx);
            let antes = a.a2dp.consumidas;
            let n = a.a2dp.tic(ctx, d);
            a.novedades(ctx, d, self.oyente.as_ref(), n);
            if a.a2dp.consumidas != antes {
                a.posiciones(ctx);
            }
        }
    }
}
