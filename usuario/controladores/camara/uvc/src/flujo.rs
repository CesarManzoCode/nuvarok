//! Un flujo de video: la negociación (UVC 1.5, 4.3), la elección del ancho de
//! banda, las transferencias y el armado de los cuadros a partir de las cargas
//! y sus cabeceras (2.4.3.3), con la foto fija de los métodos 2 (dentro del
//! flujo) y 3 (por un punto bulk aparte) (2.4.2.4).

use alloc::collections::VecDeque;
use alloc::format;
use alloc::sync::Arc;
use alloc::vec::Vec;

use controlador::buses::usb::{AparatoUsb, Punto, Terminada, TipoPunto, Transferencia};
use controlador::familias::camara::{Abierto, Bufer, Formato, Modo, Pedido, Suceso};
use controlador::{Avisos, Causa, Fallo, espera, fallo::Con};

use crate::controles::{GET_CUR, GET_MAX, GET_MIN, Peticiones};
use crate::descriptores::{self, Cuadro, FormatoUvc};
use crate::rarezas;

// Controles de la interfaz de flujo.
const VS_PROBE: u8 = 0x01;
const VS_COMMIT: u8 = 0x02;
const VS_STILL_PROBE: u8 = 0x03;
const VS_STILL_COMMIT: u8 = 0x04;
const VS_STILL_TRIGGER: u8 = 0x05;

// Cabecera de cada carga.
const FID: u8 = 1 << 0;
const EOF: u8 = 1 << 1;
const STI: u8 = 1 << 5;
const ERR: u8 = 1 << 6;

/// Errores seguidos antes de dar el flujo por roto.
const ERRORES_SEGUIDOS: u32 = 8;
/// Transferencias y bytes en vuelo como mucho.
const TRANSFERENCIAS: usize = 8;
const EN_VUELO: usize = 768 * 1024;
const POR_TRANSFERENCIA: usize = 128 * 1024;
/// Paquetes isócronos por transferencia: entre pocos milisegundos y el tope del bus.
const PAQUETES: (usize, usize) = (8, 32);
/// Cuadros que se dejan pasar antes de pedir una foto con el flujo propio.
const PREVIOS: u32 = 3;
const PLAZO_FOTO_NS: i64 = 4_000_000_000;
/// Lo menos que mide el búfer de un chorro sin cuadros: paquetes de TS enteros.
const LARGO_CONTINUO: usize = 188 * 348;
// Valores de `VS_STILL_TRIGGER`.
const DISPARAR: u8 = 1;
const DISPARAR_APARTE: u8 = 2;
const ABORTAR: u8 = 3;
/// `bUsage` de la negociación H.264: archivo con cuadros I y P, que todos dan.
const H264_ARCHIVO: u8 = 17;

struct Negociado {
    sondeo: [u8; 48],
    formato: usize,
    cuadro: usize,
    abierto: Abierto,
}

enum Forma {
    Isocrona { largos: Vec<u32> },
    Bulk { trozo: usize, carga: usize },
}

/// La carga bulk a medio recibir.
#[derive(Default)]
struct Carga {
    recibido: usize,
    /// Las banderas de su cabecera; `None` si todavía no empezó.
    banderas: Option<u8>,
    saltar: bool,
}

struct Foto {
    abierto: Abierto,
    datos: Vec<u8>,
    plazo: i64,
    disparada: bool,
    /// Método 3: la lectura pendiente en su punto y la carga a medias.
    lectura: Option<u64>,
    carga: usize,
    recibido: usize,
    /// Las banderas de la carga en curso; `None` si toca su cabecera.
    banderas: Option<u8>,
}

struct Captura {
    buferes: Vec<Arc<Bufer>>,
    libres: VecDeque<u32>,
    actual: Option<u32>,
    escrito: usize,
    fid: u8,
    marca_ns: i64,
    secuencia: u32,
    defectuoso: bool,
    transferencias: Vec<u64>,
    forma: Forma,
    carga: Carga,
    errores: u32,
    /// Un chorro sin cuadros: el búfer sale al llenarse.
    continuo: bool,
    /// Relleno alrededor de cada paquete y por dónde va dentro del tramo.
    relleno: Option<(u8, u8, u8)>,
    fase: usize,
    /// El flujo lo abrió una foto: los cuadros no salen.
    interna: bool,
    cuadros: u32,
}

pub struct Flujo {
    pub numero: u8,
    pub interfaz: u8,
    pub desc: descriptores::Flujo,
    /// El punto de las fotos aparte (método 3).
    punto_foto: Option<Punto>,
    /// Las alternativas que tienen el punto del flujo.
    alternativas: Vec<(u8, Punto)>,
    version: u16,
    rarezas: u32,
    negociado: Option<Negociado>,
    captura: Option<Captura>,
    foto: Option<Foto>,
    /// Para el diario y `describir`.
    pub cuadros: u64,
    pub defectuosos: u64,
    pub perdidos: u64,
}

fn le32(b: &[u8], i: usize) -> u32 {
    b.get(i..i + 4).and_then(|x| x.try_into().ok()).map_or(0, u32::from_le_bytes)
}

fn poner32(b: &mut [u8; 48], i: usize, v: u32) {
    if let Some(x) = b.get_mut(i..i + 4) {
        x.copy_from_slice(&v.to_le_bytes());
    }
}

impl Flujo {
    pub fn nuevo(
        numero: u8,
        interfaz: u8,
        desc: descriptores::Flujo,
        alternativas: Vec<(u8, Punto)>,
        punto_foto: Option<Punto>,
        version: u16,
        rarezas: u32,
    ) -> Flujo {
        Flujo {
            numero,
            interfaz,
            desc,
            punto_foto,
            alternativas,
            version,
            rarezas,
            negociado: None,
            captura: None,
            foto: None,
            cuadros: 0,
            defectuosos: 0,
            perdidos: 0,
        }
    }

    fn punto(&self) -> Option<Punto> {
        self.alternativas.first().map(|(_, p)| *p)
    }

    pub fn isocrono(&self) -> bool {
        self.punto().is_some_and(|p| p.tipo == TipoPunto::Isocrono)
    }

    /// Los modos, sin repetir.
    pub fn modos(&self) -> Vec<Modo> {
        let mut modos: Vec<Modo> = Vec::new();
        for f in &self.desc.formatos {
            for c in &f.cuadros {
                if !modos.iter().any(|m| m.formato == f.formato && m.ancho == c.ancho && m.alto == c.alto) {
                    modos.push(Modo { formato: f.formato, ancho: c.ancho, alto: c.alto, intervalos: c.intervalos.clone() });
                }
            }
        }
        modos
    }

    /// `true` si el aparato da fotos fijas de una forma que se sabe pedir.
    fn da_fotos(&self) -> bool {
        self.desc.metodo_foto == 2 || (self.desc.metodo_foto == 3 && self.punto_foto.is_some())
    }

    /// Las fotos fijas que el aparato da.
    pub fn fotos(&self) -> Vec<Modo> {
        if !self.da_fotos() {
            return Vec::new();
        }
        self.desc
            .formatos
            .iter()
            .flat_map(|f| {
                f.fotos.iter().map(|&(ancho, alto)| Modo {
                    formato: f.formato,
                    ancho,
                    alto,
                    intervalos: controlador::familias::camara::Intervalos::Lista(Vec::new()),
                })
            })
            .collect()
    }

    fn elegido(&self, n: &Negociado) -> Option<(&FormatoUvc, &Cuadro)> {
        let f = self.desc.formatos.get(n.formato)?;
        Some((f, f.cuadros.get(n.cuadro)?))
    }

    // --- Negociación ----------------------------------------------------------------------------

    fn largo_sondeo(&self) -> usize {
        match self.version {
            v if v < 0x0110 => 26,
            v if v < 0x0150 => 34,
            _ => 48,
        }
    }

    fn pedir_sondeo(&self, p: &Peticiones<'_>, peticion: u8, b: &mut [u8; 48]) -> Result<usize, Fallo> {
        let largo = self.largo_sondeo();
        p.leer(0, VS_PROBE, peticion, &mut b[..largo])
    }

    fn fijar_sondeo(&self, p: &Peticiones<'_>, selector: u8, b: &[u8; 48]) -> Result<(), Fallo> {
        p.fijar(0, selector, &b[..self.largo_sondeo()])
    }

    /// Corrige lo que muchas cámaras contestan mal.
    fn arreglar(&self, b: &mut [u8; 48], f: &FormatoUvc, c: &Cuadro) {
        if self.rarezas & rarezas::INDICE_CORRIDO != 0 && u16::from_le_bytes([b[0], b[1]]) > 255 {
            b[2] = b[1];
            b[0] = 1;
            b[1] = 0;
        }
        if !f.comprimido || (le32(b, 18) == 0 && self.version < 0x0110) {
            poner32(b, 18, c.maximo);
        }
        let mut carga = le32(b, 22);
        // Algunas calculan en 16 bits y extienden el signo.
        if carga & 0xffff_0000 == 0xffff_0000 {
            carga &= 0xffff;
        }
        let varias = self.isocrono() && self.alternativas.len() > 1;
        if !f.comprimido && self.rarezas & rarezas::ANCHO_DE_BANDA != 0 && varias {
            let intervalo = le32(b, 4);
            let intervalo = if intervalo > 100_000 { intervalo } else { c.intervalos.elegir(0).max(1) };
            let cuadros_por_s = u64::from(10_000_000 / intervalo + 1);
            let mut ancho = u64::from(c.ancho) * u64::from(c.alto) / 8 * u64::from(f.bpp) * cuadros_por_s / 1000;
            // Microtramas de alta velocidad.
            if self.punto().is_some_and(|p| p.por_intervalo > 1 || p.paquete_maximo >= 512) {
                ancho /= 8;
            }
            carga = u32::try_from(ancho + 12).unwrap_or(u32::MAX).max(1024);
        }
        if varias {
            let maximo = self.alternativas.iter().map(|(_, p)| p.bytes_por_intervalo()).max().unwrap_or(0);
            carga = carga.min(u32::try_from(maximo).unwrap_or(u32::MAX));
        }
        poner32(b, 22, carga);
    }

    fn negociar(&self, p: &Peticiones<'_>, formato: usize, cuadro: usize, intervalo: u32) -> Result<[u8; 48], Fallo> {
        let no_hay = || Fallo::protocolo("ese modo no existe");
        let f = self.desc.formatos.get(formato).ok_or_else(no_hay)?;
        let c = f.cuadros.get(cuadro).ok_or_else(no_hay)?;
        let mut b = [0u8; 48];
        // Se fija el intervalo, si el formato tiene.
        b[0] = u8::from(intervalo != 0);
        b[2] = f.indice;
        b[3] = c.indice;
        poner32(&mut b, 4, intervalo);
        if f.h264 && self.version >= 0x0150 {
            b[34] = H264_ARCHIVO;
        }
        self.fijar_sondeo(p, VS_PROBE, &b)?;
        let (mut minimo, mut maximo) = (b, b);
        if self.rarezas & rarezas::SIN_MIN_MAX == 0 {
            // Algunas contestan solo la calidad, en 2 bytes.
            let mut dos = |peticion: u8, destino: &mut [u8; 48]| -> Result<(), Fallo> {
                let mut r = [0u8; 48];
                if self.pedir_sondeo(p, peticion, &mut r)? == 2 {
                    destino[12] = r[0];
                    destino[13] = r[1];
                } else {
                    *destino = r;
                }
                Ok(())
            };
            dos(GET_MIN, &mut minimo)?;
            dos(GET_MAX, &mut maximo)?;
            b[12..14].copy_from_slice(&maximo[12..14]);
        }
        let tope = self.alternativas.iter().map(|(_, p)| p.bytes_por_intervalo()).max().unwrap_or(0);
        for _ in 0..2 {
            self.fijar_sondeo(p, VS_PROBE, &b)?;
            let mut r = [0u8; 48];
            self.pedir_sondeo(p, GET_CUR, &mut r)?;
            self.arreglar(&mut r, f, c);
            b = r;
            if !self.isocrono() || le32(&b, 22) as usize <= tope || self.rarezas & rarezas::SIN_MIN_MAX != 0 {
                break;
            }
            b[8..10].copy_from_slice(&minimo[8..10]);
            b[10..12].copy_from_slice(&minimo[10..12]);
            b[12..14].copy_from_slice(&maximo[12..14]);
            b[14..16].copy_from_slice(&minimo[14..16]);
        }
        Ok(b)
    }

    pub fn preparar(&mut self, p: &Peticiones<'_>, pedido: &Pedido) -> Result<Abierto, Fallo> {
        if self.captura.is_some() {
            return Err(Fallo::nuevo(Causa::Lleno, "el flujo está capturando"));
        }
        let distancia = |c: &Cuadro| {
            let w = if pedido.ancho == 0 { u32::MAX } else { pedido.ancho };
            let h = if pedido.alto == 0 { u32::MAX } else { pedido.alto };
            u64::from(c.ancho.abs_diff(w)) + u64::from(c.alto.abs_diff(h))
        };
        let (formato, cuadro) = self
            .desc
            .formatos
            .iter()
            .enumerate()
            .filter(|(_, f)| f.formato == pedido.formato)
            .flat_map(|(i, f)| f.cuadros.iter().enumerate().map(move |(j, c)| (i, j, c)))
            .min_by_key(|(_, _, c)| distancia(c))
            .map(|(i, j, _)| (i, j))
            .ok_or_else(|| Fallo::no_soportado(&format!("capturar en {}", pedido.formato.nombre())))?;
        let c = &self.desc.formatos[formato].cuadros[cuadro];
        let intervalo = if pedido.intervalo == 0 { c.defecto } else { c.intervalos.elegir(pedido.intervalo) };
        let (ancho, alto) = (c.ancho, c.alto);
        let sondeo = self.negociar(p, formato, cuadro, intervalo).con("negociar el modo")?;
        let mut largo = le32(&sondeo, 18) as usize;
        if self.desc.formatos[formato].continuo {
            largo = largo.max(LARGO_CONTINUO);
        }
        if largo == 0 || largo > 64 << 20 {
            return Err(Fallo::protocolo(format!("la cámara dice cuadros de {largo} bytes")));
        }
        let formato_de_salida = self.desc.formatos[formato].formato;
        let abierto = Abierto {
            formato: formato_de_salida,
            ancho,
            alto,
            intervalo: le32(&sondeo, 4),
            linea: formato_de_salida.linea(ancho).map_or(0, |l| u32::try_from(l).unwrap_or(0)),
            largo,
        };
        self.negociado = Some(Negociado { sondeo, formato, cuadro, abierto });
        Ok(abierto)
    }

    // --- Transferencias -------------------------------------------------------------------------

    pub fn capturando(&self) -> bool {
        self.captura.is_some()
    }

    /// La menor alternativa que da lo que pide la negociación.
    fn alternativa(&self, carga: u32) -> Result<(u8, Punto), Fallo> {
        let carga = carga.max(1) as usize;
        self.alternativas
            .iter()
            .filter(|(_, p)| p.bytes_por_intervalo() >= carga)
            .min_by_key(|(_, p)| p.bytes_por_intervalo())
            .copied()
            .ok_or_else(|| Fallo::nuevo(Causa::NoSoportado, format!("ninguna alternativa da los {carga} bytes por intervalo que pide el modo")))
    }

    pub fn iniciar(&mut self, a: &mut dyn AparatoUsb, avisos: &Avisos, aviso: u32, buferes: Vec<Arc<Bufer>>) -> Result<(), Fallo> {
        if self.captura.is_some() {
            return Err(Fallo::nuevo(Causa::Lleno, "el flujo ya está capturando"));
        }
        let (sondeo, largo) = self
            .negociado
            .as_ref()
            .map(|n| (n.sondeo, n.abierto.largo))
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, "no se preparó un modo"))?;
        if buferes.is_empty() || buferes.iter().any(|b| b.largo() < largo) {
            return Err(Fallo::nuevo(Causa::Argumento, "faltan búferes o son chicos"));
        }
        let interfaz = self.interfaz;
        self.fijar_sondeo(&Peticiones { aparato: a, interfaz }, VS_COMMIT, &sondeo).con("confirmar el modo")?;
        let carga = le32(&sondeo, 22);
        let (punto, forma, cuantas) = if self.isocrono() {
            let (alternativa, punto) = self.alternativa(carga)?;
            a.alternar(interfaz, alternativa)?;
            if self.rarezas & rarezas::DESPERTAR_AL_ELEGIR != 0 {
                a.alternar(interfaz, 0)?;
                a.alternar(interfaz, alternativa)?;
            }
            let paquete = punto.bytes_por_intervalo().max(1);
            let paquetes = (POR_TRANSFERENCIA / paquete).clamp(PAQUETES.0, PAQUETES.1);
            let cuantas = (EN_VUELO / (paquete * paquetes)).clamp(3, TRANSFERENCIAS);
            let largos = alloc::vec![u32::try_from(paquete).unwrap_or(0); paquetes];
            (punto.direccion, Forma::Isocrona { largos }, cuantas)
        } else {
            let punto = self.punto().ok_or_else(|| Fallo::protocolo("el flujo no tiene punto"))?;
            let paquete = usize::from(punto.paquete_maximo.max(8));
            let carga = (carga as usize).max(paquete);
            let trozo = carga.min(POR_TRANSFERENCIA).div_ceil(paquete) * paquete;
            (punto.direccion, Forma::Bulk { trozo, carga }, 4)
        };
        let libres = (0..buferes.len() as u32).collect();
        let formato = self.negociado.as_ref().and_then(|n| self.desc.formatos.get(n.formato));
        let (continuo, relleno) = formato.map_or((false, None), |f| (f.continuo, f.relleno));
        self.captura = Some(Captura {
            buferes,
            libres,
            actual: None,
            escrito: 0,
            fid: 0xff,
            marca_ns: 0,
            secuencia: 0,
            defectuoso: false,
            transferencias: Vec::new(),
            forma,
            carga: Carga::default(),
            errores: 0,
            continuo,
            relleno,
            fase: 0,
            interna: false,
            cuadros: 0,
        });
        for _ in 0..cuantas {
            if let Err(e) = self.encolar(a, avisos, aviso, punto) {
                // Con unas pocas basta si el bus no tiene lugar para más.
                if self.captura.as_ref().is_some_and(|c| c.transferencias.len() >= 2) && e.causa == Causa::Lleno {
                    break;
                }
                self.detener(a);
                return Err(e.en("encolar las lecturas del flujo"));
            }
        }
        Ok(())
    }

    fn encolar(&mut self, a: &mut dyn AparatoUsb, avisos: &Avisos, aviso: u32, punto: u8) -> Result<(), Fallo> {
        let Some(c) = &mut self.captura else { return Ok(()) };
        let que = match &c.forma {
            Forma::Isocrona { largos } => Transferencia::LeerIsocrona(largos.clone()),
            Forma::Bulk { trozo, .. } => Transferencia::Leer(*trozo),
        };
        c.transferencias.push(a.encolar(punto, que, avisos, aviso)?);
        Ok(())
    }

    /// Cancela la lectura de la foto aparte, si hay una.
    fn soltar_foto(&mut self, a: &mut dyn AparatoUsb) {
        let Some(id) = self.foto.as_mut().and_then(|f| f.lectura.take()) else { return };
        let Some(punto) = self.punto_foto else { return };
        let _ = a.cancelar(punto.direccion);
        let _ = espera::hasta(200_000, || !matches!(a.recoger(id), Err(e) if e.causa == Causa::Lleno));
    }

    pub fn detener(&mut self, a: &mut dyn AparatoUsb) {
        // Una foto pendiente queda: su plazo dice que no salió.
        self.soltar_foto(a);
        let Some(c) = self.captura.take() else { return };
        let Some(punto) = self.punto().map(|p| p.direccion) else { return };
        let _ = a.cancelar(punto);
        for id in c.transferencias {
            // Un aparato quitado no las termina.
            let _ = espera::hasta(200_000, || !matches!(a.recoger(id), Err(e) if e.causa == Causa::Lleno));
        }
        if a.ausente() {
            return;
        }
        if self.isocrono() {
            let _ = a.alternar(self.interfaz, 0);
        } else {
            // En bulk, quitar el rechazo del punto es la señal de parar.
            let _ = a.despejar(punto);
        }
    }

    pub fn devolver(&mut self, indice: u32) {
        if let Some(c) = &mut self.captura
            && (indice as usize) < c.buferes.len()
            && !c.libres.contains(&indice)
            && c.actual != Some(indice)
        {
            c.libres.push_back(indice);
        }
    }

    // --- Armado de cuadros ------------------------------------------------------------------------

    fn completar(&mut self, sucesos: &mut Vec<Suceso>) {
        let Some(n) = &self.negociado else { return };
        let comprimido = self.desc.formatos.get(n.formato).is_some_and(|f| f.comprimido);
        let esperado = n.abierto.largo;
        let camara = self.numero;
        let Some(c) = &mut self.captura else { return };
        let Some(indice) = c.actual.take() else { return };
        let largo = c.escrito;
        let defectuoso = c.defectuoso || (!comprimido && largo < esperado);
        c.escrito = 0;
        c.defectuoso = false;
        c.cuadros = c.cuadros.saturating_add(1);
        self.cuadros = self.cuadros.wrapping_add(1);
        if defectuoso {
            self.defectuosos = self.defectuosos.wrapping_add(1);
        }
        if c.interna {
            c.libres.push_back(indice);
        } else {
            sucesos.push(Suceso::Cuadro { camara, indice, largo, marca_ns: c.marca_ns, secuencia: c.secuencia, defectuoso });
        }
    }

    /// La cabecera de una carga. Devuelve su largo y sus banderas si lo que
    /// sigue va al cuadro (o a la foto).
    fn cabecera(&mut self, datos: &[u8], sucesos: &mut Vec<Suceso>) -> Option<(usize, u8)> {
        let largo = usize::from(*datos.first()?);
        let banderas = *datos.get(1)?;
        if largo < 2 || largo > datos.len() {
            return None;
        }
        if banderas & STI != 0 && self.desc.metodo_foto == 2 && self.foto.as_ref().is_some_and(|f| f.disparada) {
            return Some((largo, banderas));
        }
        let fid = banderas & FID;
        let mjpeg = self.negociado.as_ref().is_some_and(|n| n.abierto.formato == Formato::Mjpeg);
        let c = self.captura.as_mut()?;
        if c.actual.is_some() && c.escrito != 0 && fid != c.fid {
            self.completar(sucesos);
        } else if self.rarezas & rarezas::MJPEG_SIN_EOF != 0
            && mjpeg
            && c.actual.is_some()
            && c.escrito != 0
            && datos.get(largo..largo + 2) == Some(&[0xff, 0xd8])
        {
            c.defectuoso = true;
            c.fid ^= FID;
            self.completar(sucesos);
        }
        let c = self.captura.as_mut()?;
        if c.fid != fid {
            c.secuencia = c.secuencia.wrapping_add(1);
            c.marca_ns = biblioteca::tiempo::monotonico();
        }
        if c.actual.is_none() {
            // El resto de un cuadro que no se tomó. Un chorro no tiene cuadros
            // que esperar: sigue donde haya lugar.
            if fid == c.fid && !c.continuo {
                if self.rarezas & rarezas::SIN_FID != 0 && banderas & EOF != 0 {
                    c.fid ^= FID;
                }
                return None;
            }
            c.actual = c.libres.pop_front();
            if c.actual.is_none() {
                c.fid = fid;
                self.perdidos = self.perdidos.wrapping_add(1);
                return None;
            }
            c.escrito = 0;
            c.defectuoso = false;
        }
        c.fid = fid;
        // Cada carga trae paquetes enteros.
        c.fase = 0;
        if banderas & ERR != 0 {
            c.defectuoso = true;
        }
        Some((largo, banderas))
    }

    /// Copia al búfer en curso. Un chorro sin cuadros sigue en el siguiente.
    fn volcar(&mut self, mut datos: &[u8], sucesos: &mut Vec<Suceso>) {
        while !datos.is_empty() {
            let Some(c) = &mut self.captura else { return };
            let Some(indice) = c.actual else { return };
            let copiado = c.buferes.get(indice as usize).map_or(0, |b| b.escribir(c.escrito, datos));
            c.escrito = c.escrito.saturating_add(copiado);
            datos = datos.get(copiado..).unwrap_or_default();
            if datos.is_empty() {
                return;
            }
            if !c.continuo || c.escrito == 0 {
                c.defectuoso = true;
                return;
            }
            self.completar(sucesos);
            let Some(c) = &mut self.captura else { return };
            c.actual = c.libres.pop_front();
            if c.actual.is_none() {
                self.perdidos = self.perdidos.wrapping_add(1);
                return;
            }
            c.marca_ns = biblioteca::tiempo::monotonico();
            c.secuencia = c.secuencia.wrapping_add(1);
        }
    }

    fn datos(&mut self, datos: &[u8], banderas: u8, sucesos: &mut Vec<Suceso>) {
        if banderas & STI != 0
            && self.desc.metodo_foto == 2
            && let Some(f) = self.foto.as_mut().filter(|f| f.disparada)
        {
            let cabe = f.abierto.largo.saturating_sub(f.datos.len());
            f.datos.extend_from_slice(&datos[..datos.len().min(cabe)]);
            return;
        }
        let Some((desde, largo, paso)) = self.captura.as_ref().and_then(|c| c.relleno) else {
            return self.volcar(datos, sucesos);
        };
        // De cada tramo solo va el paquete.
        let (desde, paso) = (usize::from(desde), usize::from(paso));
        let hasta = desde + usize::from(largo);
        let mut resto = datos;
        while !resto.is_empty() {
            let Some(fase) = self.captura.as_ref().map(|c| c.fase) else { return };
            let (tope, util) = if fase < desde {
                (desde, false)
            } else if fase < hasta {
                (hasta, true)
            } else {
                (paso, false)
            };
            let n = tope.saturating_sub(fase).clamp(1, resto.len());
            let (parte, sigue) = resto.split_at(n);
            if util {
                self.volcar(parte, sucesos);
            }
            if let Some(c) = &mut self.captura {
                c.fase = (fase + n) % paso.max(1);
            }
            resto = sigue;
        }
    }

    fn fin(&mut self, banderas: u8, sucesos: &mut Vec<Suceso>) {
        if banderas & EOF == 0 {
            return;
        }
        if banderas & STI != 0
            && self.desc.metodo_foto == 2
            && self.foto.as_ref().is_some_and(|f| f.disparada && !f.datos.is_empty())
        {
            if let Some(f) = self.foto.take() {
                let abierto = Abierto { largo: f.datos.len(), ..f.abierto };
                sucesos.push(Suceso::Foto { camara: self.numero, datos: f.datos, abierto });
            }
            return;
        }
        if self.captura.as_ref().is_some_and(|c| c.actual.is_some() && c.escrito != 0) {
            self.completar(sucesos);
            if self.rarezas & rarezas::SIN_FID != 0
                && let Some(c) = &mut self.captura
            {
                c.fid ^= FID;
            }
        }
    }

    /// Un paquete con su propia cabecera (isócrono).
    fn paquete(&mut self, p: &[u8], sucesos: &mut Vec<Suceso>) {
        if self.rarezas & rarezas::ISIGHT != 0 {
            return self.paquete_isight(p, sucesos);
        }
        if let Some((largo, banderas)) = self.cabecera(p, sucesos) {
            self.datos(&p[largo..], banderas, sucesos);
            self.fin(banderas, sucesos);
        }
    }

    /// Las iSight mandan un paquete de cabecera por imagen (con la marca
    /// 11223344 deadbeefdeadface, a veces tras un byte) y después solo datos.
    fn paquete_isight(&mut self, p: &[u8], sucesos: &mut Vec<Suceso>) {
        const MARCA: [u8; 12] = [0x11, 0x22, 0x33, 0x44, 0xde, 0xad, 0xbe, 0xef, 0xde, 0xad, 0xfa, 0xce];
        let cabecera = p.get(2..14) == Some(&MARCA) || p.get(3..15) == Some(&MARCA);
        let Some(c) = &mut self.captura else { return };
        if cabecera {
            if c.actual.is_some() && c.escrito != 0 {
                self.completar(sucesos);
            }
            let Some(c) = &mut self.captura else { return };
            if c.actual.is_none() {
                c.actual = c.libres.pop_front();
                c.escrito = 0;
                c.defectuoso = false;
            }
            c.secuencia = c.secuencia.wrapping_add(1);
            c.marca_ns = biblioteca::tiempo::monotonico();
        } else if c.actual.is_some() {
            self.datos(p, 0, sucesos);
            let lleno = self.negociado.as_ref().map_or(0, |n| n.abierto.largo);
            if self.captura.as_ref().is_some_and(|c| c.escrito >= lleno) {
                self.completar(sucesos);
            }
        }
    }

    /// Un trozo de una carga bulk: la carga termina con uno corto o al llegar a
    /// su largo.
    fn trozo(&mut self, datos: &[u8], sucesos: &mut Vec<Suceso>) {
        let Some(c) = &mut self.captura else { return };
        let Forma::Bulk { trozo, carga } = c.forma else { return };
        // Un paquete vacío fuera de una carga no dice nada.
        if datos.is_empty() && c.carga.banderas.is_none() && !c.carga.saltar {
            return;
        }
        c.carga.recibido = c.carga.recibido.saturating_add(datos.len());
        let termina = datos.len() < trozo || c.carga.recibido >= carga;
        let (empezada, saltar) = (c.carga.banderas, c.carga.saltar);
        if let Some(banderas) = empezada {
            self.datos(datos, banderas, sucesos);
        } else if !saltar {
            // La primera parte de la carga trae la cabecera.
            let cabecera = self.cabecera(datos, sucesos);
            if let Some(c) = &mut self.captura {
                c.carga.banderas = cabecera.map(|(_, b)| b);
                c.carga.saltar = cabecera.is_none();
            }
            if let Some((largo, banderas)) = cabecera {
                self.datos(&datos[largo..], banderas, sucesos);
            }
        }
        if termina {
            if let Some(banderas) = self.captura.as_ref().and_then(|c| c.carga.banderas) {
                self.fin(banderas, sucesos);
            }
            if let Some(c) = &mut self.captura {
                c.carga = Carga::default();
            }
        }
    }

    fn terminada(&mut self, t: &Terminada, sucesos: &mut Vec<Suceso>) {
        if t.paquetes.is_empty() {
            self.trozo(t.datos.get(..t.largo).unwrap_or(&t.datos), sucesos);
            return;
        }
        for p in &t.paquetes {
            let inicio = p.desplazamiento as usize;
            let fin = inicio.saturating_add(p.largo as usize);
            match t.datos.get(inicio..fin) {
                Some(x) if p.bien => {
                    if !x.is_empty() {
                        self.paquete(x, sucesos);
                    }
                }
                _ => {
                    if let Some(c) = &mut self.captura {
                        c.defectuoso = true;
                    }
                }
            }
        }
    }

    /// Llegó el aviso de una transferencia de este flujo.
    pub fn atender(&mut self, a: &mut dyn AparatoUsb, avisos: &Avisos, aviso: u32, id: u64, sucesos: &mut Vec<Suceso>) {
        if self.foto.as_ref().is_some_and(|f| f.lectura == Some(id)) {
            return self.atender_foto(a, avisos, aviso, id, sucesos);
        }
        let Some(c) = &mut self.captura else { return };
        let Some(i) = c.transferencias.iter().position(|&x| x == id) else { return };
        c.transferencias.swap_remove(i);
        let Some(punto) = self.punto().map(|p| p.direccion) else { return };
        match a.recoger(id) {
            Ok(t) => {
                if let Some(c) = &mut self.captura {
                    c.errores = 0;
                }
                self.terminada(&t, sucesos);
            }
            Err(e) => {
                if a.ausente() || e.causa == Causa::Ausente {
                    return;
                }
                if e.causa == Causa::Rechazado {
                    let _ = a.despejar(punto);
                }
                let Some(c) = &mut self.captura else { return };
                c.defectuoso = true;
                c.carga = Carga::default();
                c.errores = c.errores.saturating_add(1);
                if c.errores >= ERRORES_SEGUIDOS {
                    self.detener(a);
                    sucesos.push(Suceso::Fallo {
                        camara: self.numero,
                        texto: format!("{ERRORES_SEGUIDOS} errores seguidos leyendo el video: {}", e.texto),
                    });
                    return;
                }
            }
        }
        // El disparo de la foto propia, con el flujo ya asentado.
        if let Some(c) = &self.captura
            && c.interna
            && c.cuadros >= PREVIOS
            && self.foto.as_ref().is_some_and(|f| !f.disparada)
            && let Err(e) = self.disparar(a, avisos, aviso)
        {
            self.abandonar_foto(a, &e.texto, sucesos);
            return;
        }
        // La foto propia ya salió: se suelta el flujo.
        if self.captura.as_ref().is_some_and(|c| c.interna) && self.foto.is_none() {
            self.detener(a);
            return;
        }
        if let Err(e) = self.encolar(a, avisos, aviso, punto) {
            if self.captura.as_ref().is_some_and(|c| c.transferencias.is_empty()) {
                self.detener(a);
                sucesos.push(Suceso::Fallo { camara: self.numero, texto: format!("no se pudo seguir leyendo: {}", e.texto) });
            }
        }
    }

    // --- Foto fija ------------------------------------------------------------------------------

    fn disparar(&mut self, a: &mut dyn AparatoUsb, avisos: &Avisos, aviso: u32) -> Result<(), Fallo> {
        let aparte = self.desc.metodo_foto == 3;
        // La lectura va antes: el aparato manda la foto en cuanto se le pide.
        if aparte {
            self.leer_foto(a, avisos, aviso)?;
        }
        let p = Peticiones { aparato: a, interfaz: self.interfaz };
        p.fijar(0, VS_STILL_TRIGGER, &[if aparte { DISPARAR_APARTE } else { DISPARAR }])?;
        if let Some(f) = &mut self.foto {
            f.disparada = true;
        }
        Ok(())
    }

    /// Bytes de cada lectura del punto de las fotos.
    fn trozo_foto(punto: Punto, carga: usize) -> usize {
        let paquete = usize::from(punto.paquete_maximo.max(8));
        carga.clamp(paquete, POR_TRANSFERENCIA).div_ceil(paquete) * paquete
    }

    fn leer_foto(&mut self, a: &mut dyn AparatoUsb, avisos: &Avisos, aviso: u32) -> Result<(), Fallo> {
        let punto = self.punto_foto.ok_or_else(|| Fallo::protocolo("la foto aparte no tiene punto"))?;
        let Some(f) = &mut self.foto else { return Ok(()) };
        let trozo = Flujo::trozo_foto(punto, f.carga);
        f.lectura = Some(a.encolar(punto.direccion, Transferencia::Leer(trozo), avisos, aviso)?);
        Ok(())
    }

    /// Suma un trozo a la foto aparte. `Ok(true)` cuando está entera.
    fn sumar_foto(f: &mut Foto, datos: &[u8], trozo: usize) -> Result<bool, &'static str> {
        if datos.is_empty() && f.banderas.is_none() {
            return Ok(false);
        }
        f.recibido = f.recibido.saturating_add(datos.len());
        let termina = datos.len() < trozo || f.recibido >= f.carga;
        let (banderas, cuerpo) = match f.banderas {
            Some(b) => (b, datos),
            None => {
                let &[largo, banderas, ..] = datos else { return Err("una carga sin cabecera") };
                let cuerpo = datos.get(usize::from(largo).max(2)..).ok_or("una cabecera más larga que su carga")?;
                (banderas, cuerpo)
            }
        };
        f.banderas = Some(banderas);
        if banderas & ERR != 0 {
            return Err("la cámara marcó un error en ella");
        }
        let cabe = f.abierto.largo.saturating_sub(f.datos.len());
        f.datos.extend_from_slice(&cuerpo[..cuerpo.len().min(cabe)]);
        if termina {
            f.banderas = None;
            f.recibido = 0;
        }
        Ok(termina && banderas & EOF != 0 && !f.datos.is_empty())
    }

    fn atender_foto(&mut self, a: &mut dyn AparatoUsb, avisos: &Avisos, aviso: u32, id: u64, sucesos: &mut Vec<Suceso>) {
        let Some(punto) = self.punto_foto else { return };
        let Some(f) = &mut self.foto else { return };
        f.lectura = None;
        let trozo = Flujo::trozo_foto(punto, f.carga);
        let entera = match a.recoger(id) {
            Ok(t) => Flujo::sumar_foto(f, t.datos.get(..t.largo).unwrap_or(&t.datos), trozo),
            Err(e) => {
                if a.ausente() || e.causa == Causa::Ausente {
                    return;
                }
                if e.causa == Causa::Rechazado {
                    let _ = a.despejar(punto.direccion);
                }
                return self.abandonar_foto(a, &e.texto, sucesos);
            }
        };
        match entera {
            Ok(true) => {
                if let Some(f) = self.foto.take() {
                    let abierto = Abierto { largo: f.datos.len(), ..f.abierto };
                    sucesos.push(Suceso::Foto { camara: self.numero, datos: f.datos, abierto });
                }
            }
            Ok(false) => {
                if let Err(e) = self.leer_foto(a, avisos, aviso) {
                    self.abandonar_foto(a, &e.texto, sucesos);
                }
            }
            Err(motivo) => self.abandonar_foto(a, motivo, sucesos),
        }
    }

    fn abandonar_foto(&mut self, a: &mut dyn AparatoUsb, motivo: &str, sucesos: &mut Vec<Suceso>) {
        if self.desc.metodo_foto == 3 && self.foto.as_ref().is_some_and(|f| f.disparada) && !a.ausente() {
            self.soltar_foto(a);
            // Que deje de mandarla, o la próxima empezaría con sus restos.
            let _ = Peticiones { aparato: a, interfaz: self.interfaz }.fijar(0, VS_STILL_TRIGGER, &[ABORTAR]);
        }
        if self.captura.as_ref().is_some_and(|c| c.interna) {
            self.detener(a);
        }
        if self.foto.take().is_some() {
            sucesos.push(Suceso::Fallo { camara: self.numero, texto: format!("la foto fija no salió: {motivo}") });
        }
    }

    /// Negocia la foto y la dispara; sin captura en curso abre un flujo propio.
    pub fn foto(&mut self, a: &mut dyn AparatoUsb, avisos: &Avisos, aviso: u32, pedido: &Pedido) -> Result<(), Fallo> {
        if !self.da_fotos() {
            return Err(Fallo::no_soportado("la foto fija del aparato"));
        }
        if self.foto.is_some() {
            return Err(Fallo::nuevo(Causa::Lleno, "ya hay una foto en curso"));
        }
        // El formato de la foto es el del flujo: se usa el que se está capturando.
        let formato = match (&self.captura, &self.negociado) {
            (Some(_), Some(n)) => self.desc.formatos.get(n.formato).map(|f| f.formato),
            _ => Some(pedido.formato),
        };
        if formato != Some(pedido.formato) {
            return Err(Fallo::no_soportado("una foto en otro formato que el del flujo"));
        }
        let interna = self.captura.is_none();
        if interna {
            let de_flujo = Pedido { formato: pedido.formato, ancho: 0, alto: 0, intervalo: 0 };
            let abierto = self.preparar(&Peticiones { aparato: a, interfaz: self.interfaz }, &de_flujo)?;
            let buferes = alloc::vec![Bufer::nuevo(abierto.largo)?, Bufer::nuevo(abierto.largo)?];
            self.iniciar(a, avisos, aviso, buferes)?;
            if let Some(c) = &mut self.captura {
                c.interna = true;
            }
        }
        match self.negociar_foto(a, pedido) {
            Ok((abierto, carga)) => {
                let plazo = biblioteca::tiempo::monotonico().saturating_add(PLAZO_FOTO_NS);
                self.foto = Some(Foto {
                    abierto,
                    datos: Vec::new(),
                    plazo,
                    disparada: false,
                    lectura: None,
                    carga,
                    recibido: 0,
                    banderas: None,
                });
                if !interna && let Err(e) = self.disparar(a, avisos, aviso) {
                    self.soltar_foto(a);
                    self.foto = None;
                    return Err(e);
                }
                Ok(())
            }
            Err(e) => {
                if interna {
                    self.detener(a);
                }
                Err(e)
            }
        }
    }

    /// Lo que mide la foto y cuánto trae cada carga.
    fn negociar_foto(&mut self, a: &mut dyn AparatoUsb, pedido: &Pedido) -> Result<(Abierto, usize), Fallo> {
        let n = self.negociado.as_ref().ok_or_else(|| Fallo::nuevo(Causa::Argumento, "no hay un modo negociado"))?;
        let (f, _) = self.elegido(n).ok_or_else(|| Fallo::protocolo("ese modo no existe"))?;
        let (posicion, &(ancho, alto)) = f
            .fotos
            .iter()
            .enumerate()
            .find(|(_, t)| t.0 == pedido.ancho && t.1 == pedido.alto)
            .ok_or_else(|| Fallo::no_soportado("ese tamaño de foto"))?;
        // Formato, tamaño (desde 1), compresión, bytes del cuadro y de la carga.
        let mut b = [0u8; 11];
        b[0] = f.indice;
        b[1] = u8::try_from(posicion + 1).map_err(|_| Fallo::protocolo("demasiados tamaños de foto"))?;
        let formato = f.formato;
        let p = Peticiones { aparato: a, interfaz: self.interfaz };
        p.fijar(0, VS_STILL_PROBE, &b)?;
        p.leer(0, VS_STILL_PROBE, GET_CUR, &mut b)?;
        p.fijar(0, VS_STILL_COMMIT, &b).con("confirmar la foto")?;
        let largo = le32(&b, 3) as usize;
        if largo == 0 || largo > 64 << 20 {
            return Err(Fallo::protocolo(format!("la cámara dice fotos de {largo} bytes")));
        }
        let abierto = Abierto {
            formato,
            ancho,
            alto,
            intervalo: 0,
            linea: formato.linea(ancho).map_or(0, |l| u32::try_from(l).unwrap_or(0)),
            largo,
        };
        Ok((abierto, le32(&b, 7) as usize))
    }

    pub fn proximo_plazo(&self) -> Option<i64> {
        self.foto.as_ref().map(|f| f.plazo)
    }

    pub fn vencer(&mut self, a: &mut dyn AparatoUsb, sucesos: &mut Vec<Suceso>) {
        if self.foto.as_ref().is_some_and(|f| f.plazo <= biblioteca::tiempo::monotonico()) {
            self.abandonar_foto(a, "pasó el plazo", sucesos);
        }
    }
}
