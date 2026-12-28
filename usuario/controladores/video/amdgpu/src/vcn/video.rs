//! La decodificación de H.264, H.265, VP9 y AV1 y la codificación de H.264 y
//! H.265: sesiones, cuadros y su final. Va un cuadro a la vez; el que sigue
//! espera al anterior. Las imágenes de referencia son internas de cada sesión.
//! Lo decodificado (NV12 o P010, lineal) va al búfer del que llama, y lo
//! codificado se recoge al terminar.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::familias::video::{CapacidadCodec, Codificado, Norma as NormaVideo};
use nv::tiempo::{Duracion, Instante};

use super::anillo::Clase;
use super::av1::{self, Av1};
use super::avc::Avc;
use super::codificador::{self, Codificador, Origen, Pedido as PedidoCodificar, Sesion as SesionDeCodificar};
use super::generacion::Generacion;
use super::hevc::Hevc;
use super::jpeg::Como;
use super::mensaje;
use super::motor::Motor;
use super::norma::{Norma, Preparado};
use super::tallas::{self, Estandar, SESION};
use super::vce;
use super::vce_ordenes;
use super::vp9::{self, Vp9};
use crate::base::chips::Version;
use crate::base::memoria::{BuferVideo, Memorias};
use crate::gpu::registros::{limpiar, poner_bytes, poner32};
use crate::interfaz::{Bufer, Falla, R, Registros};

/// Los números de sus trabajos y de sus códecs llevan estos bits, para no
/// chocar con los de dibujo ni con los de JPEG.
const DE_VIDEO: u64 = 1 << 62;
const CODEC_DE_VIDEO: u32 = 1 << 30;
const RESULTADOS: usize = 64;
const PLAZO_CUADRO_US: u64 = 5_000_000;
/// Lo que ocupa un cuadro comprimido, como mucho, y lo que se reserva al abrir.
const FLUJO_MAXIMO: usize = 64 << 20;
const FLUJO_INICIAL: usize = 4 << 20;
/// Dentro del búfer de mensajes: el mensaje, la respuesta y las tablas. La de
/// AV1 lleva detrás de los segmentos el sitio del grano de película.
const EN_RETORNO: usize = 4096;
const EN_TABLA: usize = 8192;
const MENSAJES: usize = 32768;
/// Lo más que se reserva para las referencias o el contexto de una sesión.
const RESERVA_MAXIMA: u64 = 1 << 30;

/// Las probabilidades de partida de VP9, con las que empieza su contexto.
const PROBABILIDADES_VP9: &[u8] = include_bytes!("../../tablas/vp9.bin");

/// Los trabajos que son de aquí.
pub fn es_trabajo(trabajo: u64) -> bool {
    trabajo >> 62 == 1
}

/// Los códecs que son de aquí.
pub fn es_codec(codec: u32) -> bool {
    codec >= CODEC_DE_VIDEO
}

/// El número de flujo de cada norma para el firmware y la clase de su parte.
fn numeros(norma: Estandar) -> (u32, u32) {
    match norma {
        Estandar::H264 => (0x07, 0x06),
        Estandar::H265 => (0x10, 0x0d),
        Estandar::Vp9 => (0x11, 0x0e),
        Estandar::Av1 => (0x13, 0x11),
    }
}

/// Lo que se pide al abrir una sesión.
pub struct Pedido {
    pub norma: Estandar,
    pub ancho: u32,
    pub alto: u32,
    /// La salida es P010.
    pub diez: bool,
    pub referencias: usize,
}

/// Dónde queda el cuadro: luz y, a `croma` bytes, el color.
pub struct Destino {
    pub id: u32,
    pub bufer: Rc<dyn Bufer>,
    pub paso: u32,
    pub croma: u32,
    pub diez: bool,
}

struct Sesion {
    cliente: u32,
    pedido: Pedido,
    lector: Box<dyn Norma>,
    /// La sesión y el contexto del firmware.
    contexto: BuferVideo,
    referencias: BuferVideo,
    mensajes: BuferVideo,
    flujo: BuferVideo,
    numero: u32,
    /// El firmware tiene la sesión: se pierde si el motor se reinicia.
    abierta: bool,
}

struct EnVuelo {
    trabajo: u64,
    numero: u32,
    limite: Instante,
    /// El códec que codifica; los de decodificar no lo llevan.
    codificador: Option<u32>,
    /// Sigue vivo mientras el motor escriba o lea en él.
    _bufer: Rc<dyn Bufer>,
}

pub struct Video {
    motor: Motor,
    /// En Vega se codifica con otro motor, el VCE; en los demás, con `motor`.
    vce: Option<R<vce::Motor>>,
    generacion: Generacion,
    sesiones: BTreeMap<u32, Sesion>,
    codificadores: BTreeMap<u32, Box<dyn SesionDeCodificar>>,
    /// La versión menor de la interfaz de codificar del firmware, si es la que
    /// se sabe hablar.
    interfaz: Option<u32>,
    /// El firmware del codificador AV1 pide el aviso de su arreglo.
    arreglo_av1: bool,
    /// Lo codificado que todavía no se recogió.
    codificados: BTreeMap<u64, (u32, Codificado)>,
    siguiente: u32,
    trabajos: u64,
    en_vuelo: Option<EnVuelo>,
    resultados: BTreeMap<u64, Option<Falla>>,
}

/// La parte de la norma que UVD 7 entiende: la de VCN hasta donde coinciden.
/// En H.264 lleva además las listas de escalado dentro del mensaje.
fn parte_uvd(norma: Estandar, p: &Preparado) -> Vec<u8> {
    let largo = if norma == Estandar::H264 { 976 } else { 244 };
    let mut parte = p.parte.get(..largo).unwrap_or(&p.parte).to_vec();
    if norma == Estandar::H264
        && let Some(listas) = parte.get_mut(36..36 + p.tabla.len())
    {
        listas.copy_from_slice(&p.tabla);
    }
    parte
}

/// Qué normas decodifica un motor y hasta qué medidas.
pub fn capacidades(generacion: Generacion, version: Version) -> Vec<CapacidadCodec> {
    let chico = matches!(generacion, Generacion::Uvd7 | Generacion::V1);
    let (ancho, alto) = if chico { (4096, 4096) } else { (8192, 4352) };
    let una = |norma, ancho_maximo, alto_maximo, bits| CapacidadCodec { norma, codifica: false, ancho_maximo, alto_maximo, bits };
    let mut normas = alloc::vec![
        una(NormaVideo::H264, 4096, 4096, 8),
        una(NormaVideo::H265, ancho, alto, 10),
    ];
    if generacion != Generacion::Uvd7 {
        normas.push(una(NormaVideo::Vp9, ancho, alto, 10));
    }
    // Desde VCN 3, menos el recortado de la 3.0.33.
    if !(chico || generacion == Generacion::V2 || version == (3, 0, 33)) {
        normas.push(una(NormaVideo::Av1, 8192, 4352, 10));
    }
    // Codifican el VCE de Vega y VCN 1 a 5; la 3.0.33 no trae codificador, y
    // AV1 se codifica desde VCN 4.
    let codifica: &[(NormaVideo, u32)] = match generacion {
        // H.264 en el VCE y H.265 en UVD.
        Generacion::Uvd7 => &[(NormaVideo::H264, 8), (NormaVideo::H265, 8)],
        Generacion::V1 => &[(NormaVideo::H264, 8), (NormaVideo::H265, 8)],
        _ if version == (3, 0, 33) => &[],
        Generacion::V4 | Generacion::V405 | Generacion::V5 => {
            &[(NormaVideo::H264, 8), (NormaVideo::H265, 10), (NormaVideo::Av1, 10)]
        }
        _ => &[(NormaVideo::H264, 8), (NormaVideo::H265, 10)],
    };
    for &(norma, bits) in codifica {
        let (ancho_maximo, alto_maximo) = (codificador::ANCHO_MAXIMO, codificador::ALTO_MAXIMO);
        normas.push(CapacidadCodec { norma, codifica: true, ancho_maximo, alto_maximo, bits });
    }
    normas
}

/// Los búferes de un trabajo de sesión (abrir o cerrar).
fn de_sesion(s: &Sesion) -> [(Clase, u64); 2] {
    [(Clase::Sesion, s.contexto.direccion()), (Clase::Mensaje, s.mensajes.direccion())]
}

impl Video {
    /// `firmware` es la versión que declara su archivo.
    pub fn nuevo(motor: Motor, generacion: Generacion, version: Version, firmware: u32, vce: Option<R<vce::Motor>>) -> Video {
        Video {
            motor,
            vce,
            generacion,
            arreglo_av1: matches!(version, (4, 0, 2 | 5 | 6)),
            sesiones: BTreeMap::new(),
            codificadores: BTreeMap::new(),
            // Versión mayor 1; la menor va en los bits 12 a 19.
            interfaz: (firmware >> 20 & 0xf == 1).then_some(firmware >> 12 & 0xff),
            codificados: BTreeMap::new(),
            siguiente: CODEC_DE_VIDEO,
            trabajos: 0,
            en_vuelo: None,
            resultados: BTreeMap::new(),
        }
    }

    pub fn informe(&self, regs: &dyn Registros) -> String {
        let mut estado = if self.motor.encendido() { self.motor.estado(regs) } else { String::from("apagado") };
        match &self.vce {
            Some(Ok(v)) if v.encendido() => estado = format!("{estado}; {}", v.estado(regs)),
            Some(Err(f)) => estado = format!("{estado}; sin codificador: {f}"),
            _ => {}
        }
        format!(
            "video ({:?}): {} sesiones de decodificar y {} de codificar, {}",
            self.generacion,
            self.sesiones.len(),
            self.codificadores.len(),
            estado
        )
    }

    /// Espera a que el motor llegue al trabajo `numero`.
    fn hasta(&self, regs: &dyn Registros, numero: u32, limite: Instante) -> R<()> {
        loop {
            if self.motor.hecho(regs) == numero {
                return Ok(());
            }
            if limite.vencido() {
                return Err(Falla::nueva(format!("video: el motor no terminó a tiempo: {}", self.motor.estado(regs))));
            }
            regs.dormir_us(100);
        }
    }

    fn plazo() -> Instante {
        Instante::ahora().mas(Duracion::desde_us(PLAZO_CUADRO_US))
    }

    fn anotar(&mut self, trabajo: u64, fallo: Option<Falla>) {
        self.resultados.insert(trabajo, fallo);
        while self.resultados.len() > RESULTADOS {
            self.resultados.pop_first();
        }
    }

    /// El motor no contesta: se apaga y el próximo cuadro lo arranca de nuevo.
    /// El firmware olvida las sesiones; sus referencias siguen en memoria.
    fn reiniciar(&mut self, regs: &dyn Registros, f: Falla) -> Falla {
        self.olvidar();
        match self.apagar_motores(regs) {
            Ok(()) => f,
            Err(g) => Falla::nueva(format!("{f}; y al apagarlo: {g}")),
        }
    }

    fn olvidar(&mut self) {
        self.sesiones.values_mut().for_each(|s| s.abierta = false);
        self.codificadores.values_mut().for_each(|c| c.olvidar());
    }

    /// Apaga el motor y, donde lo hay aparte, el de codificar.
    fn apagar_motores(&mut self, regs: &dyn Registros) -> R<()> {
        let dec = self.motor.apagar(regs);
        let cod = match &mut self.vce {
            Some(Ok(v)) => v.apagar(regs),
            _ => Ok(()),
        };
        dec.and(cod)
    }

    /// El VCE, si la sesión `id` es suya.
    fn del_vce(&self, id: u32) -> Option<&vce::Motor> {
        let suya = self.codificadores.get(&id).is_some_and(|c| c.del_vce());
        match &self.vce {
            Some(Ok(v)) if suya => Some(v),
            _ => None,
        }
    }

    /// El número del último trabajo de codificar terminado del motor de `id`.
    fn codificado(&self, regs: &dyn Registros, id: u32) -> u32 {
        match self.del_vce(id) {
            Some(v) => v.codificado(regs),
            None => self.motor.codificado(regs),
        }
    }

    fn encender_codificador(&mut self, regs: &dyn Registros, memorias: &Memorias, id: u32) -> R<()> {
        let suya = self.codificadores.get(&id).is_some_and(|c| c.del_vce());
        match &mut self.vce {
            Some(Ok(v)) if suya => v.encender(regs, memorias),
            _ => self.motor.encender(regs, memorias),
        }
    }

    fn codificador_encendido(&self, id: u32) -> bool {
        self.del_vce(id).map_or(self.motor.encendido(), vce::Motor::encendido)
    }

    /// Manda las órdenes de la sesión `id` al motor que codifica.
    fn mandar_codificacion(&mut self, regs: &dyn Registros, memorias: &Memorias, id: u32, ordenes: &[u32]) -> R<u32> {
        let c = self.codificadores.get(&id).ok_or_else(|| Falla::nueva("video: la sesión ya no existe"))?;
        match &mut self.vce {
            Some(Ok(v)) if c.del_vce() => v.codificar(regs, memorias, c.ordenes(), ordenes),
            _ => self.motor.codificar(regs, memorias, c.ordenes(), ordenes),
        }
    }

    fn sin_sesiones(&self) -> bool {
        self.sesiones.is_empty() && self.codificadores.is_empty()
    }

    /// Cierra el trabajo en vuelo si ya terminó o venció.
    pub fn recoger(&mut self, regs: &dyn Registros) {
        let Some(v) = &self.en_vuelo else { return };
        let hecho = match v.codificador {
            Some(id) => self.codificado(regs, id),
            None => self.motor.hecho(regs),
        };
        let terminado = hecho == v.numero;
        if !terminado && !v.limite.vencido() {
            return;
        }
        let Some(v) = self.en_vuelo.take() else { return };
        let mut fallo = (!terminado).then(|| {
            let vce = v.codificador.and_then(|id| self.del_vce(id)).map(|e| e.estado(regs));
            let estado = vce.unwrap_or_else(|| self.motor.estado(regs));
            let f = Falla::nueva(format!("video: el cuadro no terminó a tiempo: {estado}"));
            self.reiniciar(regs, f)
        });
        if let Some(id) = v.codificador.filter(|_| terminado)
            && let Some(c) = self.codificadores.get_mut(&id)
        {
            match c.recoger(regs) {
                Ok(salida) => {
                    self.codificados.insert(v.trabajo, (id, salida));
                    while self.codificados.len() > RESULTADOS {
                        self.codificados.pop_first();
                    }
                }
                Err(f) => fallo = Some(f),
            }
        }
        self.anotar(v.trabajo, fallo);
    }

    pub fn esperar(&mut self, regs: &dyn Registros, trabajo: u64) -> R<()> {
        while self.en_vuelo.as_ref().is_some_and(|v| v.trabajo == trabajo) {
            self.recoger(regs);
            regs.dormir_us(100);
        }
        match self.resultados.get(&trabajo) {
            Some(Some(f)) => Err(f.clone()),
            Some(None) => Ok(()),
            None if trabajo <= self.trabajos | DE_VIDEO => Ok(()),
            None => Err(Falla::nueva(format!("video: no se conoce el trabajo {trabajo:#x}"))),
        }
    }

    pub fn como(&mut self, regs: &dyn Registros, trabajo: u64) -> R<Como> {
        self.recoger(regs);
        if self.en_vuelo.as_ref().is_some_and(|v| v.trabajo == trabajo) {
            return Ok(Como::EnCurso);
        }
        Ok(match self.resultados.get(&trabajo) {
            Some(Some(f)) => Como::Fallido(f.clone()),
            Some(None) => Como::Terminado,
            None if trabajo <= self.trabajos | DE_VIDEO => Como::Terminado,
            None => return Err(Falla::nueva(format!("video: no se conoce el trabajo {trabajo:#x}"))),
        })
    }

    /// En VCN 1 el JPEG va dentro del motor: lo enciende, con el video quieto.
    pub fn prestar(&mut self, regs: &dyn Registros, memorias: &Memorias) -> R<()> {
        self.vaciar(regs);
        self.motor.encender(regs, memorias)
    }

    /// Devuelto el préstamo, sin sesiones el motor se apaga.
    pub fn devolver(&mut self, regs: &dyn Registros) -> R<()> {
        if self.sin_sesiones() { self.apagar_motores(regs) } else { Ok(()) }
    }

    /// Espera al trabajo en vuelo, si hay uno. Su fallo queda anotado en él.
    fn vaciar(&mut self, regs: &dyn Registros) {
        if let Some(trabajo) = self.en_vuelo.as_ref().map(|v| v.trabajo) {
            let _ = self.esperar(regs, trabajo);
        }
    }

    /// Manda el mensaje de abrir la sesión `id` y espera a que el motor lo lea.
    fn abrir_en_motor(&mut self, regs: &dyn Registros, memorias: &Memorias, id: u32) -> R<()> {
        self.motor.encender(regs, memorias)?;
        let s = self.sesiones.get(&id).ok_or_else(|| Falla::nueva("video: la sesión ya no existe"))?;
        let (tipo, _) = numeros(s.pedido.norma);
        let abrir = if self.generacion == Generacion::Uvd7 { mensaje::uvd_abrir } else { mensaje::abrir };
        poner_bytes(&s.mensajes, 0, &abrir(id, tipo, s.pedido.ancho, s.pedido.alto));
        let buferes = de_sesion(s);
        let numero = self.motor.enviar(regs, memorias, &buferes, false);
        if let Err(f) = self.hasta(regs, numero, Self::plazo()) {
            return Err(self.reiniciar(regs, f));
        }
        if let Some(s) = self.sesiones.get_mut(&id) {
            s.abierta = true;
        }
        Ok(())
    }

    pub fn abrir(&mut self, regs: &dyn Registros, memorias: &Memorias, cliente: u32, pedido: Pedido) -> R<u32> {
        let (norma, ancho, alto, diez) = (pedido.norma, pedido.ancho, pedido.alto, pedido.diez);
        let referencias = pedido.referencias.clamp(1, 16);
        let huecos = match norma {
            Estandar::Vp9 => vp9::HUECOS,
            Estandar::Av1 => av1::HUECOS,
            _ => referencias + 1,
        };
        let lector: Box<dyn Norma> = match norma {
            Estandar::H264 => Box::new(Avc::nuevo(referencias)),
            Estandar::H265 => Box::new(Hevc::nuevo(referencias, diez)),
            Estandar::Vp9 => Box::new(Vp9::nuevo(diez)),
            Estandar::Av1 => Box::new(Av1::nuevo(diez)),
        };
        let en_referencias = tallas::referencias(self.generacion, norma, ancho, alto, diez, huecos as u64);
        let en_contexto = SESION + tallas::contexto(self.generacion, norma, ancho, alto, diez, huecos as u64);
        if en_referencias > RESERVA_MAXIMA || en_contexto > RESERVA_MAXIMA {
            return Err(Falla::nueva(format!("video: {ancho}×{alto} con {referencias} referencias pide demasiada memoria")));
        }
        let contexto = memorias.reservar_video(en_contexto.next_multiple_of(4096) as usize, 4096)?;
        limpiar(&contexto, 0, contexto.largo());
        match norma {
            Estandar::Vp9 => poner_bytes(&contexto, SESION as usize, PROBABILIDADES_VP9),
            Estandar::Av1 => poner_bytes(&contexto, SESION as usize, tallas::probabilidades_av1(self.generacion)),
            _ => {}
        }
        let id = self.siguiente;
        self.siguiente = id.checked_add(1).ok_or_else(|| Falla::nueva("video: se acabaron los números de códec"))?;
        let sesion = Sesion {
            cliente,
            lector,
            contexto,
            referencias: memorias.reservar_video(en_referencias.next_multiple_of(4096) as usize, 4096)?,
            mensajes: memorias.reservar_video(MENSAJES, 4096)?,
            flujo: memorias.reservar_video(FLUJO_INICIAL, 4096)?,
            numero: 0,
            abierta: false,
            pedido: Pedido { referencias, ..pedido },
        };
        self.vaciar(regs);
        self.sesiones.insert(id, sesion);
        if let Err(f) = self.abrir_en_motor(regs, memorias, id) {
            self.sesiones.remove(&id);
            if self.sin_sesiones() {
                let _ = self.apagar_motores(regs);
            }
            return Err(f);
        }
        Ok(id)
    }

    /// Cierra una sesión; con la última el motor se apaga.
    pub fn cerrar(&mut self, regs: &dyn Registros, memorias: &Memorias, id: u32) -> R<()> {
        self.vaciar(regs);
        if self.codificadores.contains_key(&id) {
            return self.cerrar_codificador(regs, memorias, id);
        }
        let s = self.sesiones.get(&id).ok_or_else(|| Falla::nueva(format!("video: no existe el códec {id}")))?;
        let mut r = Ok(());
        if s.abierta && self.motor.encendido() {
            let cerrar = if self.generacion == Generacion::Uvd7 { mensaje::uvd_cerrar(id) } else { mensaje::cerrar(id) };
            poner_bytes(&s.mensajes, 0, &cerrar);
            let buferes = de_sesion(s);
            let numero = self.motor.enviar(regs, memorias, &buferes, false);
            if let Err(f) = self.hasta(regs, numero, Self::plazo()) {
                r = Err(self.reiniciar(regs, f));
            }
        }
        // Con el motor parado o ya contestado, su memoria se puede devolver.
        self.sesiones.remove(&id);
        if self.sin_sesiones() {
            r = r.and(self.apagar_motores(regs));
        }
        r
    }

    fn cerrar_codificador(&mut self, regs: &dyn Registros, memorias: &Memorias, id: u32) -> R<()> {
        let mut r = Ok(());
        let encendido = self.codificador_encendido(id);
        if let Some(c) = self.codificadores.get_mut(&id)
            && c.abierta()
            && encendido
        {
            let ordenes = c.cierre();
            r = self.ordenar_y_esperar(regs, memorias, id, &ordenes);
        }
        self.codificadores.remove(&id);
        self.codificados.retain(|_, (de, _)| *de != id);
        if self.sin_sesiones() {
            r = r.and(self.apagar_motores(regs));
        }
        r
    }

    /// Manda órdenes de sesión de un codificador y espera a que el motor las lea.
    fn ordenar_y_esperar(&mut self, regs: &dyn Registros, memorias: &Memorias, id: u32, ordenes: &[u32]) -> R<()> {
        let numero = self.mandar_codificacion(regs, memorias, id, ordenes)?;
        let limite = Self::plazo();
        while self.codificado(regs, id) != numero {
            if limite.vencido() {
                let estado = self.del_vce(id).map_or_else(|| self.motor.estado(regs), |v| v.estado(regs));
                let f = Falla::nueva(format!("video: el codificador no contestó a tiempo: {estado}"));
                return Err(self.reiniciar(regs, f));
            }
            regs.dormir_us(100);
        }
        Ok(())
    }

    /// Abre en el firmware la sesión del codificador `id`.
    fn abrir_codificador_en_motor(&mut self, regs: &dyn Registros, memorias: &Memorias, id: u32) -> R<()> {
        self.encender_codificador(regs, memorias, id)?;
        let c = self.codificadores.get_mut(&id).ok_or_else(|| Falla::nueva("video: la sesión ya no existe"))?;
        let ordenes = c.inicio();
        self.ordenar_y_esperar(regs, memorias, id, &ordenes)?;
        if let Some(c) = self.codificadores.get_mut(&id) {
            c.dar_por_abierta();
        }
        Ok(())
    }

    pub fn abrir_codificador(
        &mut self,
        regs: &dyn Registros,
        memorias: &Memorias,
        cliente: u32,
        pedido: PedidoCodificar,
    ) -> R<u32> {
        let id = self.siguiente;
        self.siguiente = id.checked_add(1).ok_or_else(|| Falla::nueva("video: se acabaron los números de códec"))?;
        // En Vega H.264 va al VCE y H.265 a UVD.
        let uvd = self.generacion == Generacion::Uvd7;
        let c: Box<dyn SesionDeCodificar> = if uvd && !pedido.h265 {
            match &self.vce {
                Some(Ok(_)) => {
                    let suyas = self.codificadores.values().filter(|c| c.del_vce()).count();
                    if suyas >= vce::SESIONES {
                        return Err(Falla::nueva(format!("video: el VCE no lleva más de {} sesiones", vce::SESIONES)));
                    }
                    Box::new(vce_ordenes::Codificador::nuevo(memorias, id, cliente, pedido)?)
                }
                Some(Err(f)) => return Err(f.clone()),
                None => return Err(Falla::nueva("video: este chip no trae codificador de H.264")),
            }
        } else {
            // UVD 7 habla una sola versión de su interfaz.
            let menor = if uvd {
                1
            } else {
                self.interfaz
                    .ok_or_else(|| Falla::nueva("video: el firmware no trae la interfaz de codificar que se sabe hablar"))?
            };
            Box::new(Codificador::nuevo(memorias, self.generacion, menor, self.arreglo_av1, cliente, pedido)?)
        };
        self.vaciar(regs);
        self.codificadores.insert(id, c);
        if let Err(f) = self.abrir_codificador_en_motor(regs, memorias, id) {
            self.codificadores.remove(&id);
            if self.sin_sesiones() {
                let _ = self.apagar_motores(regs);
            }
            return Err(f);
        }
        Ok(id)
    }

    /// Manda a codificar el cuadro que está en `bufer`, descrito por `origen`.
    pub fn codificar(
        &mut self,
        regs: &dyn Registros,
        memorias: &Memorias,
        id: u32,
        origen: &Origen,
        bufer: Rc<dyn Bufer>,
        clave: bool,
    ) -> R<u64> {
        self.vaciar(regs);
        let c = self.codificadores.get(&id).ok_or_else(|| Falla::nueva(format!("video: no existe el códec {id}")))?;
        if !c.abierta() {
            self.abrir_codificador_en_motor(regs, memorias, id)?;
        }
        let c = self.codificadores.get_mut(&id).ok_or_else(|| Falla::nueva("video: la sesión ya no existe"))?;
        let ordenes = c.cuadro(origen, clave);
        let numero = self.mandar_codificacion(regs, memorias, id, &ordenes)?;
        self.trabajos = self.trabajos.wrapping_add(1) & (DE_VIDEO - 1);
        let trabajo = DE_VIDEO | self.trabajos;
        self.en_vuelo = Some(EnVuelo { trabajo, numero, limite: Self::plazo(), codificador: Some(id), _bufer: bufer });
        Ok(trabajo)
    }

    /// Las medidas de un códec de codificar y si es de 10 bits.
    pub fn forma_de_codificador(&self, id: u32) -> Option<(u32, u32, bool)> {
        self.codificadores.get(&id).map(|c| c.forma())
    }

    pub fn tomar_codificado(&mut self, regs: &dyn Registros, id: u32, trabajo: u64) -> R<Codificado> {
        self.esperar(regs, trabajo)?;
        match self.codificados.get(&trabajo) {
            Some((de, _)) if *de == id => {}
            _ => return Err(Falla::nueva(format!("video: el códec {id} no tiene nada del trabajo {trabajo:#x}"))),
        }
        self.codificados
            .remove(&trabajo)
            .map(|(_, c)| c)
            .ok_or_else(|| Falla::nueva("video: lo codificado ya se entregó"))
    }

    pub fn cerrar_cliente(&mut self, regs: &dyn Registros, memorias: &Memorias, cliente: u32) -> R<()> {
        let suyos: Vec<u32> = self
            .sesiones
            .iter()
            .filter(|(_, s)| s.cliente == cliente)
            .map(|(id, _)| *id)
            .chain(self.codificadores.iter().filter(|(_, c)| c.cliente() == cliente).map(|(id, _)| *id))
            .collect();
        let mut r = Ok(());
        for id in suyos {
            r = r.and(self.cerrar(regs, memorias, id));
        }
        r
    }

    /// Apaga el motor; el cuadro que tuviera se da por perdido. Las sesiones
    /// siguen: el próximo cuadro lo enciende otra vez.
    /// El PSP volvió a cargar el microcódigo en otro lugar: los motores se
    /// apagan y lo toman al encender; las sesiones se abren de nuevo en ellos.
    pub fn recargar(&mut self, regs: &dyn Registros, lugar: u64, codificador: Option<R<u64>>) -> R<()> {
        let apagado = self.apagar(regs, "se volvió a cargar su microcódigo");
        self.motor.fijar_codigo(lugar);
        match (&mut self.vce, codificador) {
            (Some(Ok(v)), Some(Ok(l))) => v.fijar_codigo(l),
            (suyo @ Some(Ok(_)), Some(Err(f))) => *suyo = Some(Err(f)),
            _ => {}
        }
        apagado
    }

    pub fn apagar(&mut self, regs: &dyn Registros, motivo: &str) -> R<()> {
        if let Some(v) = self.en_vuelo.take() {
            self.anotar(v.trabajo, Some(Falla::nueva(format!("video: {motivo}"))));
        }
        self.olvidar();
        self.apagar_motores(regs)
    }

    pub fn decodificar(
        &mut self,
        regs: &dyn Registros,
        memorias: &Memorias,
        id: u32,
        datos: &[u8],
        destino: &Destino,
        referencias: &[u32],
    ) -> R<u64> {
        if datos.len() > FLUJO_MAXIMO {
            return Err(Falla::nueva(format!("video: el cuadro mide {} bytes; hasta {FLUJO_MAXIMO}", datos.len())));
        }
        self.vaciar(regs);
        let s = self.sesiones.get_mut(&id).ok_or_else(|| Falla::nueva(format!("video: no existe el códec {id}")))?;
        if destino.diez != s.pedido.diez {
            return Err(Falla::nueva("video: el búfer de destino no es del formato con que se abrió el códec"));
        }
        let preparados = s.lector.preparar(datos, destino.id, referencias)?;
        if !s.abierta {
            self.abrir_en_motor(regs, memorias, id)?;
        }
        let mut ultimo = None;
        for p in &preparados {
            if let Some((_, numero, limite)) = ultimo {
                // Un paquete con dos cuadros: el segundo espera al primero.
                if let Err(f) = self.hasta(regs, numero, limite) {
                    return Err(self.reiniciar(regs, f));
                }
            }
            let numero = self.cuadro(regs, memorias, id, p, destino)?;
            self.trabajos = self.trabajos.wrapping_add(1) & (DE_VIDEO - 1);
            ultimo = Some((DE_VIDEO | self.trabajos, numero, Self::plazo()));
        }
        let (trabajo, numero, limite) = ultimo.ok_or_else(|| Falla::nueva("video: los datos no traen ningún cuadro"))?;
        let bufer = destino.bufer.clone();
        self.en_vuelo = Some(EnVuelo { trabajo, numero, limite, codificador: None, _bufer: bufer });
        Ok(trabajo)
    }

    /// Arma el mensaje de un cuadro y lo manda.
    fn cuadro(
        &mut self,
        regs: &dyn Registros,
        memorias: &Memorias,
        id: u32,
        p: &Preparado,
        destino: &Destino,
    ) -> R<u32> {
        let generacion = self.generacion;
        let s = self.sesiones.get_mut(&id).ok_or_else(|| Falla::nueva("video: la sesión ya no existe"))?;
        let norma = s.pedido.norma;
        if p.ancho == 0 || p.alto == 0 || p.ancho > s.pedido.ancho || p.alto > s.pedido.alto {
            return Err(Falla::nueva(format!(
                "video: el cuadro es de {}×{} y el códec se abrió para {}×{}",
                p.ancho, p.alto, s.pedido.ancho, s.pedido.alto
            )));
        }
        // El motor escribe filas enteras de a 16.
        let bytes_por_muestra = if destino.diez { 2 } else { 1 };
        let luz = u64::from(destino.paso) * u64::from(p.alto.next_multiple_of(16));
        if u64::from(p.ancho) * bytes_por_muestra > u64::from(destino.paso)
            || luz > u64::from(destino.croma)
            || u64::from(destino.croma) + luz / 2 > destino.bufer.largo() as u64
        {
            return Err(Falla::nueva(format!("video: el cuadro de {}×{} no cabe en el búfer de destino", p.ancho, p.alto)));
        }

        // El comprimido, en múltiplos de 128 bytes con el resto en cero.
        let largo = p.flujo.len().next_multiple_of(128);
        if largo > s.flujo.largo() {
            s.flujo = memorias.reservar_video(largo.next_multiple_of(1 << 20), 4096)?;
        }
        limpiar(&s.flujo, 0, largo);
        poner_bytes(&s.flujo, 0, &p.flujo);

        let cola_unica = generacion.cola_unica();
        let mut buferes = alloc::vec![
            (Clase::Sesion, s.contexto.direccion()),
            (Clase::Mensaje, s.mensajes.direccion()),
            (Clase::Referencias, s.referencias.direccion()),
            (Clase::Contexto, s.contexto.direccion() + SESION),
        ];
        limpiar(&s.mensajes, EN_RETORNO, MENSAJES - EN_RETORNO);
        poner_bytes(&s.mensajes, EN_TABLA, &p.tabla);
        let tabla = s.mensajes.direccion() + EN_TABLA as u64;
        let clase = if matches!(norma, Estandar::Vp9 | Estandar::Av1) { Clase::Probabilidades } else { Clase::Escalado };
        buferes.push((clase, tabla));
        let uvd = generacion == Generacion::Uvd7;
        if !cola_unica {
            // La respuesta del firmware: solo su cabecera (en UVD, su largo).
            if uvd {
                poner32(&s.mensajes, EN_RETORNO, 2048);
            } else {
                poner32(&s.mensajes, EN_RETORNO, 44);
                poner32(&s.mensajes, EN_RETORNO + 4, 44);
            }
            buferes.push((Clase::Retorno, s.mensajes.direccion() + EN_RETORNO as u64));
        }
        buferes.push((Clase::Flujo, s.flujo.direccion()));
        buferes.push((Clase::Destino, destino.bufer.direccion()));

        let alineacion = tallas::alineacion(generacion, norma, s.pedido.ancho, s.pedido.diez);
        s.numero = s.numero.wrapping_add(1);
        let comun = mensaje::Cuadro {
            tipo: numeros(norma).0,
            ancho: p.ancho,
            alto: p.alto,
            largo_flujo: largo as u32,
            referencias: s.referencias.largo() as u32,
            salida: (u64::from(destino.croma) + luz / 2) as u32,
            contexto: (s.contexto.largo() as u64 - SESION) as u32,
            sesion: SESION as u32,
            paso_referencias: p.ancho.next_multiple_of(alineacion),
            alto_referencias: p.alto.next_multiple_of(64),
            paso_color_referencias: (p.ancho / 2).next_multiple_of(alineacion),
            // En VCN 5 las referencias van en mosaico de 256 bytes.
            mosaico_referencias: u32::from(generacion == Generacion::V5),
            // Direccionamiento de la familia de la gráfica: 10 (0) u 11 (3).
            direccionado: if cola_unica { 3 } else { 0 },
            paso_salida: destino.paso / bytes_por_muestra as u32,
            color_salida: destino.croma,
            mif: !matches!(generacion, Generacion::Uvd7 | Generacion::V1 | Generacion::V2),
        };
        let m = if uvd {
            mensaje::uvd_cuadro(id, &comun, &parte_uvd(norma, p))
        } else {
            let mut m = mensaje::cuadro(id, s.numero, &comun, numeros(norma).1, &p.parte);
            // Qué búferes van, menos el de la sesión.
            let marcas = buferes.iter().fold(0, |v, (c, _)| if *c == Clase::Sesion { v } else { v | c.bit() });
            mensaje::marcar_buferes(&mut m, marcas);
            m
        };
        if m.len() > EN_RETORNO {
            return Err(Falla::nueva("video: el mensaje no cabe"));
        }
        limpiar(&s.mensajes, 0, EN_RETORNO);
        poner_bytes(&s.mensajes, 0, &m);
        Ok(self.motor.enviar(regs, memorias, &buferes, true))
    }
}
