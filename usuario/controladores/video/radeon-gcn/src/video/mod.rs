//! Video comprimido: decodificación en UVD y codificación en VCE (H.264) y en
//! el codificador de UVD (H.265, Polaris y VegaM).
//!
//! Los motores se arrancan con la primera sesión que los pide y se apagan con
//! la última. Cada cuadro se entrega y se espera dentro del mismo pedido, así
//! que un trabajo devuelto ya terminó. Si un motor se cuelga se reinicia y sus
//! sesiones vuelven a empezar con un cuadro que no dependa de otro; lo mismo
//! tras suspender.

pub mod codificador;
pub mod codificador_h265;
pub mod decodificador;
pub mod memoria;
pub mod normas;
pub mod reloj;
pub mod uvd;
pub mod vce;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use controlador::familias::video::{CapacidadCodec, Codificado, Codificar, EstadoTrabajo, Formato, Norma, PedidoCodec};
use controlador::{Causa, Fallo, Firmware};

use self::codificador::{Codificador, Origen};
use self::codificador_h265::CodificadorH265;
use self::decodificador::{Decodificador, Destino, Lectura};
use self::uvd::{Generacion, Uvd};
use self::vce::Vce;
use crate::chip::{Chip, Familia};
use crate::memoria::Gmc;
use crate::ordenes::Ordenes;

/// Los trabajos de video llevan el bit alto, para no chocar con los de los
/// espacios de los programas.
const TRABAJO: u64 = 1 << 63;
/// Sesiones de VCE que admite el firmware.
const SESIONES_VCE: usize = 16;
/// Cuadros codificados que un códec guarda sin que se los lleven.
const GUARDADOS: usize = 8;
/// Con qué se forman los nombres de sesión que ve el firmware.
const NOMBRE_DE_SESION: u32 = 0x6e76_0000;

/// Lo que el video necesita del resto del módulo.
pub struct Medio<'a> {
    pub gmc: &'a mut Gmc,
    pub firmware: &'a Firmware,
    pub ordenes: &'a RefCell<Ordenes>,
    pub referencia_khz: u32,
}

/// La imagen de la que se codifica.
pub struct Imagen {
    pub direccion: u64,
    pub paso: u32,
    pub ancho: u32,
    pub alto: u32,
    pub formato: Formato,
}

enum Tipo {
    Lectura(Decodificador),
    H264(Codificador),
    H265(CodificadorH265),
}

impl Tipo {
    fn en_uvd(&self) -> bool {
        !matches!(self, Tipo::H264(_))
    }
}

struct Codec {
    cliente: u32,
    formato: Formato,
    tipo: Tipo,
    listos: BTreeMap<u64, Codificado>,
}

pub struct Video {
    chip: Chip,
    uvd: Option<Uvd>,
    vce: Option<Vce>,
    codecs: BTreeMap<u32, Codec>,
    siguiente: u32,
    trabajos: u64,
}

/// Lo que sabe hacer cada chip, sin encender nada.
pub fn capacidades(chip: Chip) -> Vec<CapacidadCodec> {
    let mut lista = Vec::new();
    let mut poner = |norma, codifica, (ancho_maximo, alto_maximo): (u32, u32), bits| {
        lista.push(CapacidadCodec { norma, codifica, ancho_maximo, alto_maximo, bits });
    };
    if let Some(g) = uvd::generacion(chip) {
        let lado = if g >= Generacion::V5 { (4096, 4096) } else { (2048, 1152) };
        for norma in [Norma::Mpeg2, Norma::Mpeg4, Norma::Vc1, Norma::H264] {
            poner(norma, false, lado, 8);
        }
        if g == Generacion::V6 {
            let diez = chip == Chip::Stoney || uvd::es_polaris(chip);
            poner(Norma::H265, false, (4096, 4096), if diez { 10 } else { 8 });
        }
        if uvd::es_polaris(chip) {
            poner(Norma::H265, true, (4096, 4096), 8);
        }
    }
    if vce::existe(chip) {
        let lado = match chip.familia() {
            Familia::Si | Familia::Ci => (2048, 1152),
            Familia::Vi if uvd::es_polaris(chip) => (4096, 4096),
            Familia::Vi => (4096, 2304),
        };
        poner(Norma::H264, true, lado, 8);
    }
    lista
}

impl Video {
    pub fn nuevo(chip: Chip) -> Video {
        Video { chip, uvd: None, vce: None, codecs: BTreeMap::new(), siguiente: 0, trabajos: 0 }
    }

    fn en_uvd(&self) -> usize {
        self.codecs.values().filter(|c| c.tipo.en_uvd()).count()
    }

    fn en_vce(&self) -> usize {
        self.codecs.len() - self.en_uvd()
    }

    /// UVD cargado y en marcha.
    fn asegurar_uvd(&mut self, medio: &mut Medio) -> Result<&mut Uvd, Fallo> {
        if self.uvd.is_none() {
            self.uvd = Some(Uvd::preparar(medio.gmc, self.chip, medio.firmware)?);
        }
        let chip = self.chip;
        let uvd = self.uvd.as_mut().ok_or_else(|| Fallo::protocolo("UVD sin preparar"))?;
        if !uvd.en_marcha() {
            let mmio = medio.gmc.mmio.clone();
            reloj::encender_uvd(&mmio, chip, &mut medio.ordenes.borrow_mut(), medio.referencia_khz)?;
            if let Err(f) = uvd.arrancar(medio.gmc) {
                reloj::apagar(&mmio, chip, true);
                return Err(f);
            }
        }
        Ok(uvd)
    }

    fn asegurar_vce(&mut self, medio: &mut Medio) -> Result<&mut Vce, Fallo> {
        if self.vce.is_none() {
            self.vce = Some(Vce::preparar(medio.gmc, self.chip, medio.firmware)?);
        }
        let chip = self.chip;
        let vce = self.vce.as_mut().ok_or_else(|| Fallo::protocolo("VCE sin preparar"))?;
        if !vce.en_marcha() {
            let mmio = medio.gmc.mmio.clone();
            reloj::encender_vce(&mmio, chip, &mut medio.ordenes.borrow_mut(), medio.referencia_khz)?;
            if let Err(f) = vce.arrancar(medio.gmc) {
                reloj::apagar(&mmio, chip, false);
                return Err(f);
            }
        }
        Ok(vce)
    }

    /// Apaga los motores que se quedaron sin sesiones.
    fn descansar(&mut self, medio: &mut Medio) {
        let mmio = medio.gmc.mmio.clone();
        if self.en_uvd() == 0 {
            if let Some(uvd) = self.uvd.as_mut().filter(|u| u.en_marcha()) {
                uvd.detener(&mmio);
                reloj::apagar(&mmio, self.chip, true);
            }
        }
        if self.en_vce() == 0 {
            if let Some(vce) = self.vce.as_mut().filter(|v| v.en_marcha()) {
                vce.detener(&mmio);
                reloj::apagar(&mmio, self.chip, false);
            }
        }
    }

    pub fn abrir(&mut self, medio: &mut Medio, cliente: u32, pedido: &PedidoCodec) -> Result<u32, Fallo> {
        let chip = self.chip;
        let bits = pedido.formato.bits();
        let cabe = capacidades(chip).into_iter().any(|c| {
            c.norma == pedido.norma
                && c.codifica == pedido.codifica
                && pedido.ancho != 0
                && pedido.alto != 0
                && pedido.ancho <= c.ancho_maximo
                && pedido.alto <= c.alto_maximo
                && bits <= c.bits
        });
        if !cabe || !matches!(pedido.formato, Formato::Nv12 | Formato::P010) {
            return Err(Fallo::no_soportado(&format!(
                "{} no {} {:?} de {}×{} en {:?}",
                chip.nombre(),
                if pedido.codifica { "codifica" } else { "decodifica" },
                pedido.norma,
                pedido.ancho,
                pedido.alto,
                pedido.formato
            )));
        }
        let id = self
            .siguiente
            .checked_add(1)
            .ok_or_else(|| Fallo::nuevo(Causa::Lleno, "se acabaron los números de códec"))?;
        let nombre = NOMBRE_DE_SESION.wrapping_add(id);
        let h264_en_vce = pedido.codifica && pedido.norma == Norma::H264;
        let lleno = if h264_en_vce { self.en_vce() >= SESIONES_VCE } else { self.en_uvd() >= uvd::SESIONES as usize };
        if lleno {
            return Err(Fallo::nuevo(Causa::Lleno, "el motor de video no admite más sesiones a la vez"));
        }

        let tipo = if h264_en_vce {
            self.asegurar_vce(medio)?;
            Codificador::abrir(medio.gmc, nombre, pedido.ancho, pedido.alto, pedido.tasa).map(Tipo::H264)
        } else if pedido.codifica {
            if !self.asegurar_uvd(medio)?.codifica() {
                Err(Fallo::no_soportado("codificar H.265 pide el microcódigo de UVD 1.130 en adelante"))
            } else {
                CodificadorH265::abrir(medio.gmc, pedido.ancho, pedido.alto, pedido.tasa).map(Tipo::H265)
            }
        } else {
            let lectura = match pedido.norma {
                Norma::Mpeg2 => Lectura::Mpeg2(Default::default()),
                Norma::Mpeg4 => Lectura::Mpeg4(Default::default()),
                Norma::Vc1 => Lectura::Vc1(Default::default()),
                Norma::H264 => Lectura::H264(normas::h264::Estado::nuevo()),
                Norma::H265 => Lectura::H265(normas::h265::Estado::nuevo()),
                _ => return Err(Fallo::no_soportado("esa norma no la decodifica UVD")),
            };
            self.asegurar_uvd(medio)?;
            Decodificador::abrir(medio.gmc, chip, lectura, nombre, pedido.ancho, pedido.alto).map(Tipo::Lectura)
        };
        match tipo {
            Ok(tipo) => {
                self.siguiente = id;
                self.codecs.insert(id, Codec { cliente, formato: pedido.formato, tipo, listos: BTreeMap::new() });
                Ok(id)
            }
            Err(f) => {
                self.descansar(medio);
                Err(f)
            }
        }
    }

    pub fn cerrar(&mut self, medio: &mut Medio, codec: u32) -> Result<(), Fallo> {
        let Some(c) = self.codecs.remove(&codec) else {
            return Err(Fallo::nuevo(Causa::Argumento, format!("no existe el códec {codec}")));
        };
        let resultado = match c.tipo {
            Tipo::Lectura(d) => d.cerrar(medio.gmc, self.uvd.as_mut()),
            Tipo::H264(e) => e.cerrar(medio.gmc, self.vce.as_mut()),
            Tipo::H265(e) => e.cerrar(medio.gmc, self.uvd.as_mut()),
        };
        self.descansar(medio);
        resultado
    }

    pub fn cerrar_cliente(&mut self, medio: &mut Medio, cliente: u32) -> Result<(), Fallo> {
        let suyos: Vec<u32> = self.codecs.iter().filter(|(_, c)| c.cliente == cliente).map(|(n, _)| *n).collect();
        let mut resultado = Ok(());
        for codec in suyos {
            resultado = resultado.and(self.cerrar(medio, codec));
        }
        resultado
    }

    fn numerar(&mut self) -> u64 {
        self.trabajos = self.trabajos.wrapping_add(1) & !TRABAJO;
        TRABAJO | self.trabajos
    }

    /// Si el motor no respondió, se reinicia y sus sesiones empiezan de nuevo.
    fn recuperar(&mut self, medio: &mut Medio, en_uvd: bool, f: Fallo) -> Fallo {
        if f.causa != Causa::PlazoVencido {
            return f;
        }
        let hecho = self.reiniciar_motor(medio, en_uvd);
        Fallo::nuevo(f.causa, format!("{}; {hecho}", f.texto))
    }

    fn reiniciar_motor(&mut self, medio: &mut Medio, en_uvd: bool) -> String {
        for c in self.codecs.values_mut() {
            match &mut c.tipo {
                Tipo::Lectura(d) if en_uvd => d.perder(),
                Tipo::H265(e) if en_uvd => e.perder(),
                Tipo::H264(e) if !en_uvd => e.perder(),
                _ => {}
            }
        }
        let (nombre, resultado) = if en_uvd {
            ("UVD", self.uvd.as_mut().filter(|u| u.en_marcha()).map(|u| u.reiniciar(medio.gmc)))
        } else {
            ("VCE", self.vce.as_mut().filter(|v| v.en_marcha()).map(|v| v.reiniciar(medio.gmc)))
        };
        match resultado {
            Some(Ok(())) => format!("{nombre} reiniciado: sus sesiones siguen desde un cuadro clave"),
            Some(Err(f)) => format!("FALLO al reiniciar {nombre}: {f}"),
            None => format!("{nombre} estaba apagado"),
        }
    }

    pub fn decodificar(
        &mut self,
        medio: &mut Medio,
        codec: u32,
        datos: &[u8],
        destino: Destino,
        referencias: &[u32],
    ) -> Result<u64, Fallo> {
        let chip = self.chip;
        let c = self.codecs.get(&codec).ok_or_else(|| no_existe(codec))?;
        if !matches!(c.tipo, Tipo::Lectura(_)) {
            return Err(Fallo::nuevo(Causa::Argumento, format!("el códec {codec} codifica")));
        }
        if destino.diez_bits != (c.formato == Formato::P010) {
            return Err(Fallo::nuevo(Causa::Argumento, "el destino no tiene el formato del códec"));
        }
        self.asegurar_uvd(medio)?;
        let resultado = match (self.codecs.get_mut(&codec).map(|c| &mut c.tipo), self.uvd.as_mut()) {
            (Some(Tipo::Lectura(d)), Some(uvd)) => {
                d.decodificar(medio.gmc, uvd, chip, datos, &destino, referencias)
            }
            _ => Err(no_existe(codec)),
        };
        match resultado {
            Ok(()) => Ok(self.numerar()),
            Err(f) => Err(self.recuperar(medio, true, f)),
        }
    }

    pub fn codificar(
        &mut self,
        medio: &mut Medio,
        codec: u32,
        cuadro: &Codificar,
        imagen: &Imagen,
    ) -> Result<u64, Fallo> {
        let c = self.codecs.get(&codec).ok_or_else(|| no_existe(codec))?;
        let (ancho, alto, en_uvd) = match &c.tipo {
            Tipo::H264(e) => (e.ancho, e.alto, false),
            Tipo::H265(e) => (e.ancho, e.alto, true),
            Tipo::Lectura(_) => {
                return Err(Fallo::nuevo(Causa::Argumento, format!("el códec {codec} decodifica")));
            }
        };
        let origen = recortar(cuadro, imagen, ancho, alto)?;
        if en_uvd {
            self.asegurar_uvd(medio)?;
        } else {
            self.asegurar_vce(medio)?;
        }
        let resultado = match (self.codecs.get_mut(&codec).map(|c| &mut c.tipo), self.uvd.as_mut(), self.vce.as_mut()) {
            (Some(Tipo::H264(e)), _, Some(vce)) => e.codificar(medio.gmc, vce, &origen, cuadro.clave),
            (Some(Tipo::H265(e)), Some(uvd), _) => e.codificar(medio.gmc, uvd, &origen, cuadro.clave),
            _ => Err(no_existe(codec)),
        };
        match resultado {
            Ok(hecho) => {
                let trabajo = self.numerar();
                if let Some(c) = self.codecs.get_mut(&codec) {
                    if c.listos.len() >= GUARDADOS {
                        c.listos.pop_first();
                    }
                    c.listos.insert(trabajo, hecho);
                }
                Ok(trabajo)
            }
            Err(f) => Err(self.recuperar(medio, en_uvd, f)),
        }
    }

    pub fn tomar(&mut self, codec: u32, trabajo: u64) -> Result<Codificado, Fallo> {
        let c = self.codecs.get_mut(&codec).ok_or_else(|| no_existe(codec))?;
        c.listos
            .remove(&trabajo)
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("el trabajo {trabajo:#x} no tiene nada que entregar")))
    }

    /// El estado de un trabajo, si es de video.
    pub fn estado(&self, trabajo: u64) -> Option<Result<EstadoTrabajo, Fallo>> {
        if trabajo & TRABAJO == 0 {
            return None;
        }
        let numero = trabajo & !TRABAJO;
        Some(if numero != 0 && numero <= self.trabajos {
            Ok(EstadoTrabajo::Terminado)
        } else {
            Err(Fallo::nuevo(Causa::Argumento, format!("no existe el trabajo {trabajo:#x}")))
        })
    }

    /// Antes de suspender: guarda la memoria de los procesadores y los apaga.
    pub fn suspender(&mut self, medio: &mut Medio) -> Vec<String> {
        let mut notas = Vec::new();
        let mmio = medio.gmc.mmio.clone();
        for c in self.codecs.values_mut() {
            match &mut c.tipo {
                Tipo::Lectura(d) => d.perder(),
                Tipo::H264(e) => e.perder(),
                Tipo::H265(e) => e.perder(),
            }
        }
        if let Some(uvd) = self.uvd.as_mut() {
            let en_marcha = uvd.en_marcha();
            if let Err(f) = uvd.dormir(medio.gmc) {
                notas.push(format!("FALLO: guardar UVD: {f}"));
            }
            if en_marcha {
                reloj::apagar(&mmio, self.chip, true);
            }
        }
        if let Some(vce) = self.vce.as_mut() {
            let en_marcha = vce.en_marcha();
            if let Err(f) = vce.dormir(medio.gmc) {
                notas.push(format!("FALLO: guardar VCE: {f}"));
            }
            if en_marcha {
                reloj::apagar(&mmio, self.chip, false);
            }
        }
        notas
    }

    /// Devuelve la memoria de los procesadores; arrancan con el primer uso.
    pub fn reanudar(&mut self, medio: &mut Medio) -> Vec<String> {
        let mut notas = Vec::new();
        if let Some(uvd) = self.uvd.as_mut() {
            if let Err(f) = uvd.despertar(medio.gmc) {
                notas.push(format!("FALLO: reponer UVD: {f}"));
            }
        }
        if let Some(vce) = self.vce.as_mut() {
            if let Err(f) = vce.despertar(medio.gmc) {
                notas.push(format!("FALLO: reponer VCE: {f}"));
            }
        }
        notas
    }

    /// Reinicia los motores que estén en marcha.
    pub fn reiniciar(&mut self, medio: &mut Medio) -> Vec<String> {
        let mut hecho = Vec::new();
        if self.uvd.as_ref().is_some_and(Uvd::en_marcha) {
            hecho.push(self.reiniciar_motor(medio, true));
        }
        if self.vce.as_ref().is_some_and(Vce::en_marcha) {
            hecho.push(self.reiniciar_motor(medio, false));
        }
        hecho
    }

    /// Arranca cada motor del chip, comprueba su anillo y lo deja como estaba.
    pub fn probar(&mut self, medio: &mut Medio) -> Vec<(String, Result<String, Fallo>)> {
        let mut pruebas = Vec::new();
        if uvd::generacion(self.chip).is_some() {
            let resultado = self.asegurar_uvd(medio).map(|u| {
                let (mayor, menor, _) = u.version();
                format!("en marcha con el microcódigo {mayor}.{menor}")
            });
            pruebas.push((String::from("decodificador (UVD)"), resultado));
        }
        if vce::existe(self.chip) {
            let resultado = self.asegurar_vce(medio).map(|_| String::from("en marcha"));
            pruebas.push((String::from("codificador (VCE)"), resultado));
        }
        self.descansar(medio);
        pruebas
    }

    pub fn describir(&self) -> String {
        let estado = |en_marcha: Option<bool>| match en_marcha {
            None => "sin cargar",
            Some(true) => "en marcha",
            Some(false) => "apagado",
        };
        format!(
            "video: UVD {} ({} sesiones), VCE {} ({} sesiones)\n",
            estado(self.uvd.as_ref().map(Uvd::en_marcha)),
            self.en_uvd(),
            estado(self.vce.as_ref().map(Vce::en_marcha)),
            self.en_vce()
        )
    }
}

fn no_existe(codec: u32) -> Fallo {
    Fallo::nuevo(Causa::Argumento, format!("no existe el códec {codec}"))
}

/// Comprueba la zona de origen y da las direcciones desde las que lee el
/// codificador, que la quiere con las filas completas hasta el múltiplo de 16.
fn recortar(cuadro: &Codificar, imagen: &Imagen, ancho: u32, alto: u32) -> Result<Origen, Fallo> {
    let z = cuadro.zona;
    if imagen.formato != Formato::Nv12 {
        return Err(Fallo::nuevo(Causa::Argumento, "se codifica desde NV12"));
    }
    if z.ancho != ancho || z.alto != alto {
        return Err(Fallo::no_soportado(&format!(
            "la zona mide {}×{} y el códec {ancho}×{alto}: no se escala",
            z.ancho, z.alto
        )));
    }
    if z.x % 256 != 0 || z.y % 2 != 0 {
        return Err(Fallo::no_soportado("la zona tiene que empezar en una columna múltiplo de 256 y una fila par"));
    }
    let filas = alto.next_multiple_of(16);
    let cabe = z.y.checked_add(filas).is_some_and(|f| f <= imagen.alto)
        && z.x.checked_add(ancho).is_some_and(|f| f <= imagen.ancho)
        && z.x.checked_add(ancho.next_multiple_of(64)).is_some_and(|f| f <= imagen.paso);
    if !cabe {
        return Err(Fallo::nuevo(
            Causa::Argumento,
            format!("el origen tiene que tener {filas} filas desde la zona (la altura redondeada a 16)"),
        ));
    }
    let paso = u64::from(imagen.paso);
    Ok(Origen {
        luma: imagen.direccion + u64::from(z.y) * paso + u64::from(z.x),
        croma: imagen.direccion + paso * u64::from(imagen.alto) + u64::from(z.y / 2) * paso + u64::from(z.x),
        paso: imagen.paso,
    })
}
