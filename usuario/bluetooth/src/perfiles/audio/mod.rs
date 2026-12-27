//! Audio por Bluetooth: cada aparato con A2DP o HFP se publica como una tarjeta
//! de la familia `sonido` (bus `bluetooth`). Aquí se codifica y decodifica; el
//! módulo `ctl-sonido-bluetooth` solo mueve PCM por el puente. Las teclas de
//! AVRCP y los botones de HSP salen como un aparato HID de consumo.

mod a2dp;
mod avdtp;
mod avrcp;
mod hfp;
pub mod oyente;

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
use hid::bluetooth::PRESENTAR;
use puente_bluetooth::{MAX_DATOS, Mensaje, respuesta, sonido as puente};

use self::a2dp::{A2dp, Novedad};
use self::avrcp::{Avrcp, TECLAS};
use self::hfp::{Hfp, Rol};
use self::oyente::Oyente;
use crate::perfil::{Contexto, Perfil, SucesoPuente};
use crate::perfiles::hid::{mensaje_de_entrada, presentacion, publicar_hid};
use crate::perfiles::registros;

const FUENTE_DE_AUDIO: u16 = 0x110a;
const RECEPTOR_DE_AUDIO: u16 = 0x110b;
const CONTROLADO: u16 = 0x110c;
const CONTROLADOR: u16 = 0x110e;
const CARACTERISTICAS: u16 = 0x0311;
/// Puntos de la tarjeta.
const SALIDA_A2DP: u32 = 1;
const ENTRADA_A2DP: u32 = 2;
/// Los auriculares de HFP o HSP.
const VOZ_SALIDA: u32 = 3;
const VOZ_ENTRADA: u32 = 4;
/// El teléfono del que se es manos libres.
const TEL_SALIDA: u32 = 5;
const TEL_ENTRADA: u32 = 6;
const MANOS_LIBRES: u16 = 0x111e;
const PASARELA: u16 = 0x111f;
const AURICULAR: u16 = 0x1108;
const AURICULAR_HS: u16 = 0x1131;
const PASARELA_AURICULAR: u16 = 0x1112;
const AUDIO_GENERICO: u16 = 0x1203;
const RED_DE_LA_PASARELA: u16 = 0x0301;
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
fn de_voz(punto: u32) -> bool {
    punto >= VOZ_SALIDA
}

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
    /// Se pone al crearlo.
    direccion: Option<Direccion>,
    a2dp: A2dp,
    avrcp: Avrcp,
    hfp: Hfp,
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
        if self.hfp.listo {
            let frecuencia = self.hfp.frecuencia();
            let detalle = format!("{}, {}", self.hfp.nombre_perfil(), if frecuencia == 16000 { "mSBC" } else { "CVSD" });
            let punto = |id: u32, entrada: bool, clase: u8, nombre: String, volumen_propio: bool| Punto {
                id,
                entrada,
                clase,
                nombre,
                frecuencia,
                canales: 1,
                latencia_us: 40_000,
                volumen_propio,
                detalle: detalle.clone(),
            };
            match self.hfp.rol {
                Rol::Pasarela => {
                    let volumen = self.hfp.tiene_volumen();
                    v.push(punto(VOZ_SALIDA, false, clase::LINEA, format!("{nombre} (llamada)"), volumen));
                    v.push(punto(VOZ_ENTRADA, true, clase::MICROFONO, format!("Micrófono de {nombre}"), false));
                }
                Rol::ManosLibres => {
                    v.push(punto(TEL_SALIDA, false, clase::LINEA, format!("Hacia {nombre}"), false));
                    v.push(punto(TEL_ENTRADA, true, clase::LINEA, format!("Voz de {nombre}"), false));
                }
            }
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
                Novedad::Averia(t) => self.averia(ctx, d, &t, |p| p == SALIDA_A2DP),
            }
        }
    }

    /// Los flujos de esos puntos dejan de servir.
    fn averia(&mut self, ctx: &mut Contexto, d: Direccion, texto: &str, de: impl Fn(u32) -> bool) {
        ctx.avisos.push(format!("{}: {texto}", nombre_de(ctx, d)));
        let Some(f) = self.tarjeta else { return };
        for (&flujo, x) in &mut self.flujos {
            if de(x.punto) {
                x.corriendo = false;
                ctx.puentes.enviar(f, Mensaje::nuevo(puente::aviso::AVERIA).u32(flujo).texto(texto).0);
            }
        }
    }

    fn corre(&self, punto: u32) -> bool {
        self.flujos.values().any(|f| f.punto == punto && f.corriendo)
    }

    fn de_hfp(&mut self, ctx: &mut Contexto, d: Direccion, oyente: Option<&mut Oyente>, lista: Vec<hfp::Novedad>) {
        let mut oyente = oyente;
        for n in lista {
            match n {
                hfp::Novedad::Puntos => self.actualizar(ctx, d),
                hfp::Novedad::Aviso(t) => ctx.avisos.push(format!("{}: {t}", nombre_de(ctx, d))),
                hfp::Novedad::Averia(t) => self.averia(ctx, d, &t, de_voz),
                hfp::Novedad::Tecla(op) => self.tecla(ctx, d, op),
                hfp::Novedad::Recibido(pcm, frecuencia) => {
                    if self.hfp.rol == Rol::Pasarela {
                        self.capturar(ctx, VOZ_ENTRADA, &pcm);
                        continue;
                    }
                    self.capturar(ctx, TEL_ENTRADA, &pcm);
                    let Some(o) = oyente.as_deref_mut() else { continue };
                    // Si nadie graba la llamada, suena; si nadie le habla,
                    // va el micrófono.
                    if !self.corre(TEL_ENTRADA) {
                        o.sonar(frecuencia, 1, &pcm);
                    }
                    if self.corre(TEL_SALIDA) {
                        o.dejar_de_grabar();
                    } else {
                        self.hfp.escribir(o.grabado(frecuencia).into_iter());
                    }
                }
            }
        }
    }

    /// Un botón: se aprieta y se suelta.
    fn tecla(&mut self, ctx: &mut Contexto, d: Direccion, op: u8) {
        self.mando(ctx, d);
        if let (Some(f), true, Some(bit)) = (self.mando.ficha, self.mando.abierta, TECLAS.iter().position(|&t| t == op)) {
            for bits in [1u16 << bit, 0] {
                ctx.puentes.enviar(f, mensaje_de_entrada(&bits.to_le_bytes()));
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
        let Some(f) = self.tarjeta else { return };
        for (&flujo, x) in self.flujos.iter().filter(|(_, x)| x.corriendo) {
            let Some(cuadro) = self.bytes_por_muestra(x.punto) else { continue };
            let (consumidas, vacios) = self.contadores(x.punto);
            let m = Mensaje::nuevo(puente::aviso::POSICION)
                .u32(flujo)
                .u64(consumidas.saturating_sub(x.base_consumidas).saturating_mul(cuadro))
                .u64(vacios.saturating_sub(x.base_vacios));
            ctx.puentes.enviar(f, m.0);
        }
    }

    /// Los bytes de un cuadro de un punto de salida.
    fn bytes_por_muestra(&self, punto: u32) -> Option<u64> {
        match punto {
            SALIDA_A2DP => self.a2dp.salida().map(|p| p.canales() as u64 * 2),
            VOZ_SALIDA | TEL_SALIDA => Some(2),
            _ => None,
        }
    }

    /// Muestras por canal que salieron y vacíos.
    fn contadores(&self, punto: u32) -> (u64, u64) {
        if de_voz(punto) { (self.hfp.consumidas, 0) } else { (self.a2dp.consumidas, self.a2dp.vacios) }
    }

    fn arrancar(&mut self, ctx: &mut Contexto, flujo: u32, corriendo: bool) -> Result<Vec<u8>, &'static str> {
        let x = self.flujos.get_mut(&flujo).ok_or("ese flujo no está abierto")?;
        x.corriendo = corriendo;
        let punto = x.punto;
        if de_voz(punto) {
            let d = self.direccion.ok_or("no hay conexión")?;
            if corriendo {
                self.hfp.pedir_voz(ctx, d);
            } else if !self.flujos.values().any(|f| de_voz(f.punto) && f.corriendo)
                && !(self.hfp.rol == Rol::ManosLibres && self.hfp.en_llamada())
            {
                self.hfp.colgar_voz(ctx);
            }
        } else if punto == SALIDA_A2DP {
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
                let (base_consumidas, base_vacios) = self.contadores(punto);
                self.flujos.insert(flujo, Flujo { punto, corriendo: false, base_consumidas, base_vacios });
                Ok(Mensaje::default().u32(ADELANTO_US).u32(latencia).0)
            }
            puente::pedido::DATOS => {
                let flujo = l.u32().ok_or(corto)?;
                let pcm = l.resto().chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]));
                match self.flujos.get(&flujo).map(|x| x.punto) {
                    Some(SALIDA_A2DP) => self.a2dp.escribir(pcm),
                    Some(VOZ_SALIDA | TEL_SALIDA) => self.hfp.escribir(pcm),
                    _ => {}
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
                if punto == VOZ_SALIDA && self.hfp.tiene_volumen() {
                    let v = if silencio != 0 { 0 } else { (u32::from(volumen.min(100)) * 15 / 100) as u8 };
                    if let Some(d) = self.direccion {
                        self.hfp.poner_volumen(ctx, d, v);
                    }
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
            self.mando.ficha = Some(publicar_hid(ctx, "audio", &format!("bluetooth:{d}/mando"), 0, 0));
        }
    }

    fn retirar(&mut self, ctx: &mut Contexto) {
        for f in [self.tarjeta.take(), self.mando.ficha.take()].into_iter().flatten() {
            ctx.puentes.retirar(f);
        }
    }
}

fn nuevo(d: Direccion) -> Aparato {
    Aparato { direccion: Some(d), ..Aparato::default() }
}

/// Los registros de manos libres y de auricular.
fn registros_de_voz(v: &mut Vec<Registro>) {
    let mut con = |clase: u16, canal: u8, nombre: &str, perfil: (u16, u16), atributos: &[(u16, Elemento)]| {
        let clases = [Uuid::de16(clase), Uuid::de16(AUDIO_GENERICO)];
        let mut r = Registro::rfcomm(&clases, canal, nombre, Some((Uuid::de16(perfil.0), perfil.1)));
        for (id, valor) in atributos {
            r.0.insert(*id, valor.clone());
        }
        v.push(r);
    };
    // Banda ancha (bit 5); como manos libres, además identificación y volumen.
    con(MANOS_LIBRES, hfp::CANAL_MANOS_LIBRES, "Manos libres", (MANOS_LIBRES, 0x0108), &[(CARACTERISTICAS, Elemento::u16(0x0034))]);
    let pasarela = [(RED_DE_LA_PASARELA, Elemento::u8(0)), (CARACTERISTICAS, Elemento::u16(0x0020))];
    con(PASARELA, hfp::CANAL_PASARELA, "Pasarela de voz", (MANOS_LIBRES, 0x0108), &pasarela);
    con(PASARELA_AURICULAR, hfp::CANAL_PASARELA_HSP, "Pasarela de auricular", (AURICULAR, 0x0102), &[]);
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
    registros_de_voz(&mut v);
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
        for canal in [hfp::CANAL_MANOS_LIBRES, hfp::CANAL_PASARELA_HSP, hfp::CANAL_PASARELA] {
            ctx.pila.rfcomm_ofrecer(canal);
        }
    }

    fn salida_de_audio(&mut self, canal: &mut Option<Canal>) {
        if self.oyente.is_none()
            && let Some(c) = canal.take()
        {
            // Se deja otra conexión para los perfiles que vienen después.
            let cliente = sonido::Cliente::nuevo(c);
            *canal = cliente.conectar().ok().map(|c| c.en_canal());
            match Oyente::nuevo(cliente.en_canal()) {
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
        // Manos libres antes que auricular; y si no, la pasarela de un teléfono.
        let voz = [(MANOS_LIBRES, Rol::Pasarela, false), (AURICULAR_HS, Rol::Pasarela, true), (AURICULAR, Rol::Pasarela, true), (PASARELA, Rol::ManosLibres, false)]
            .into_iter()
            .find_map(|(clase, rol, hsp)| {
                let canal = registros::de_clase(lista, clase).and_then(registros::canal_rfcomm)?;
                Some(hfp::Remoto { canal, rol, hsp })
            });
        if !receptor && !fuente && voz.is_none() {
            return;
        }
        let a = self.aparatos.entry(d).or_insert_with(|| nuevo(d));
        a.hfp.remoto = voz;
        a.receptor = receptor;
        a.fuente = fuente;
        a.control = l2cap(CONTROLADO) || l2cap(CONTROLADOR);
        // Hacia un receptor se abre desde aquí; una fuente abre sola.
        if (receptor && !a.a2dp.conectado()) || voz.is_some() {
            a.abrir_en = Some(ctx.ahora.saturating_add(ESPERA_APERTURA));
        }
    }

    fn suceso(&mut self, ctx: &mut Contexto, s: &Suceso) -> bool {
        match s {
            Suceso::CanalAbierto { de, id, psm, entrante } if *psm == a2dp::PSM => {
                let a = self.aparatos.entry(*de).or_insert_with(|| nuevo(*de));
                let n = a.a2dp.canal_abierto(ctx, *id, *entrante);
                a.novedades(ctx, *de, self.oyente.as_ref(), n);
                true
            }
            Suceso::CanalAbierto { de, id, psm, entrante } if *psm == avrcp::PSM => {
                let a = self.aparatos.entry(*de).or_insert_with(|| nuevo(*de));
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
                                ctx.puentes.enviar(f, mensaje_de_entrada(&t.to_le_bytes()));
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
            Suceso::RfcommAbierto { de, canal, dlci, entrante } => {
                let propio = *entrante && matches!(*canal, hfp::CANAL_MANOS_LIBRES | hfp::CANAL_PASARELA | hfp::CANAL_PASARELA_HSP);
                if propio {
                    self.aparatos.entry(*de).or_insert_with(|| nuevo(*de));
                }
                let Some(a) = self.aparatos.get_mut(de) else { return false };
                let mio = a.hfp.abierto(ctx, *de, *canal, *dlci, *entrante);
                if mio {
                    a.actualizar(ctx, *de);
                    // Los botones de unos auriculares.
                    if a.hfp.rol == Rol::Pasarela {
                        a.mando(ctx, *de);
                    }
                }
                mio
            }
            Suceso::RfcommDatos { de, dlci, datos } => {
                let Some(a) = self.aparatos.get_mut(de).filter(|a| a.hfp.es_mio(*dlci)) else { return false };
                let n = a.hfp.datos(ctx, *de, datos);
                a.de_hfp(ctx, *de, self.oyente.as_mut(), n);
                true
            }
            Suceso::RfcommCerrado { de, dlci } => {
                let Some(a) = self.aparatos.get_mut(de) else { return false };
                let mio = a.hfp.cerrado(ctx, *dlci);
                if mio {
                    a.actualizar(ctx, *de);
                }
                mio
            }
            Suceso::PideVoz(d) => self.aparatos.get_mut(d).is_some_and(|a| a.hfp.aceptar_voz(ctx, *d)),
            // El servicio prepara el transporte: no se toma.
            Suceso::Voz { de, resultado, .. } => {
                if let Some(a) = self.aparatos.get_mut(de) {
                    let n = a.hfp.voz_lista(ctx, *de, resultado);
                    a.de_hfp(ctx, *de, self.oyente.as_mut(), n);
                }
                false
            }
            Suceso::VozDatos { enlace, datos } => {
                let Some((&d, a)) = self.aparatos.iter_mut().find(|(_, a)| a.hfp.voz == Some(*enlace)) else { return false };
                let antes = a.hfp.consumidas;
                let n = a.hfp.voz_datos(ctx, datos);
                a.de_hfp(ctx, d, self.oyente.as_mut(), n);
                if a.hfp.consumidas != antes {
                    a.posiciones(ctx);
                }
                true
            }
            Suceso::VozCerrada { enlace } => {
                for a in self.aparatos.values_mut() {
                    if a.hfp.voz_cerrada(*enlace)
                        && let Some(o) = &mut self.oyente
                    {
                        o.dejar_de_grabar();
                    }
                }
                false
            }
            _ => false,
        }
    }

    fn pedir(
        &mut self,
        ctx: &mut Contexto,
        d: Direccion,
        datos: &[u8],
        _manijas: Vec<biblioteca::canal::ManijaRecibida>,
    ) -> Result<Vec<u8>, String> {
        let a = self.aparatos.get_mut(&d).ok_or_else(|| String::from("ese aparato no tiene voz conectada"))?;
        let que = core::str::from_utf8(datos).map_err(|_| String::from("pedido que no es texto"))?;
        a.hfp.llamada(ctx, d, que).map(|()| Vec::new()).map_err(String::from)
    }

    fn bateria(&self, d: Direccion) -> Option<u8> {
        self.aparatos.get(&d)?.hfp.bateria
    }

    fn puente(&mut self, ctx: &mut Contexto, ficha: u32, s: SucesoPuente) {
        let Some((d, a)) = self.por_ficha(ficha) else { return };
        let es_mando = a.mando.ficha == Some(ficha);
        match s {
            SucesoPuente::Abierto if es_mando => {}
            SucesoPuente::Abierto => {
                a.abierta = true;
                a.decir_puntos(ctx);
            }
            SucesoPuente::Cerrado if es_mando => a.mando.abierta = false,
            SucesoPuente::Cerrado => {
                a.abierta = false;
                a.flujos.clear();
                a.a2dp.parar(ctx);
                if !(a.hfp.rol == Rol::ManosLibres && a.hfp.en_llamada()) {
                    a.hfp.colgar_voz(ctx);
                }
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
            SucesoPuente::Mensaje { datos, .. } if es_mando => match datos.first() {
                Some(&PRESENTAR) => {
                    a.mando.abierta = true;
                    let nombre = nombre_de(ctx, d);
                    ctx.puentes.enviar(ficha, presentacion(0, 0, 0, &nombre, &descriptor_mando()));
                }
                // Un mando no tiene informes que pedir ni que poner.
                Some(&orden) => ctx.puentes.enviar(ficha, Vec::from([orden, 1])),
                None => {}
            },
            SucesoPuente::Mensaje { id, datos } => {
                let mut l = Lector::nuevo(&datos);
                let Some(op) = l.u32() else { return };
                let r = a.pedido(ctx, op, &mut l);
                ctx.puentes.responder(ficha, id, respuesta(r.as_deref().map_err(|t| *t)));
            }
        }
    }

    fn detalle(&self, d: Direccion) -> Option<String> {
        let a = self.aparatos.get(&d)?;
        let mut partes: Vec<String> = a.puntos.iter().map(|p| format!("{} {} Hz", p.detalle, p.frecuencia)).collect();
        if a.hfp.listo && a.puntos.iter().all(|p| !de_voz(p.id)) {
            partes.push(String::from(a.hfp.nombre_perfil()));
        }
        if a.avrcp.canal.is_some() {
            let v = if a.avrcp.volumen_absoluto { " con volumen absoluto" } else { "" };
            partes.push(format!("control remoto{v}"));
        }
        (!partes.is_empty()).then(|| format!("audio: {}", partes.join("; ")))
    }

    fn plazo(&self) -> Option<i64> {
        self.aparatos.values().flat_map(|a| [a.abrir_en, a.a2dp.plazo(), a.avrcp.plazo(), a.hfp.plazo()]).flatten().min()
    }

    fn tic(&mut self, ctx: &mut Contexto) {
        for (&d, a) in &mut self.aparatos {
            if a.abrir_en.is_some_and(|t| ctx.ahora >= t) {
                a.abrir_en = None;
                if a.receptor && !a.a2dp.conectado() {
                    a.a2dp.abrir(ctx, d);
                }
                a.hfp.abrir(ctx, d);
                if a.control {
                    a.avrcp.abrir(ctx, d);
                }
            }
            a.avrcp.tic(ctx);
            let n = a.hfp.tic(ctx);
            a.de_hfp(ctx, d, self.oyente.as_mut(), n);
            let antes = a.a2dp.consumidas;
            let n = a.a2dp.tic(ctx, d);
            a.novedades(ctx, d, self.oyente.as_ref(), n);
            if a.a2dp.consumidas != antes {
                a.posiciones(ctx);
            }
        }
    }
}
