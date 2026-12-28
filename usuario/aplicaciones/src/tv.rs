//! La imagen de la televisión: del transporte al video del programa elegido
//! (PES de ISO/IEC 13818-1), partido en cuadros, decodificado por la gráfica y
//! mostrado según su marca de tiempo. MPEG-2 y H.264, que es lo que alguna
//! gráfica decodifica. El sonido va aparte (`tv_sonido`), con el mismo reloj.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use camara::ts::{Cortador, PAQUETE, carga, pid_de};
use video::cliente::{Cliente as Video, Superficie};
use video::codec::{Abierto, Decodificador, PorGrafica, Pedido, abrir_decodificador};
use video::interfaz::{Formato, Norma};
use video::protocolo::formato;
use video_flujo::bits::unidades;
use video_flujo::h264::{self, Orden};

/// Lo más que se junta de un PES o de un cuadro antes de darlo por roto.
const TOPE: usize = 8 << 20;
/// Cuadros ya decodificados que esperan su momento.
const ESPERAN: usize = 8;
/// Reloj de las marcas: 90 kHz, en 33 bits.
const MARCAS: u64 = 1 << 33;
/// Entre dos cuadros sin marca: 25 por segundo.
const DURACION: u64 = 3600;
/// Lo que se retrasa la imagen para que alcance a decodificarse.
const COLCHON_NS: i64 = 500_000_000;

struct Motor {
    g: PorGrafica,
    superficies: Vec<Superficie>,
    /// Del flujo, en macrobloques enteros.
    ancho: u32,
    alto: u32,
    /// Lo que se ve.
    visible: (u32, u32),
}

impl Motor {
    fn nuevo(video: &Video, norma: Norma, ancho: u32, alto: u32, visible: (u32, u32), referencias: u8) -> Result<Motor, String> {
        if ancho == 0 || alto == 0 || ancho > 4096 || alto > 4096 {
            return Err(format!("el video dice medir {}×{}", ancho, alto));
        }
        let pedido = Pedido { norma, ancho, alto, formato: Formato::Nv12, referencias, tasa: None };
        let g = match abrir_decodificador(video, &pedido, &[]).map_err(|e| format!("{}", e))? {
            Abierto::Grafica(g) => g,
            Abierto::Programa(_) => return Err(String::from("no hay decodificador en la gráfica")),
        };
        let mut superficies = Vec::new();
        for _ in 0..usize::from(referencias) + ESPERAN + 2 {
            let s = g.cliente().crear_superficie(ancho, alto, formato::numero(Formato::Nv12), true);
            superficies.push(s.map_err(|e| format!("sin memoria de video para los cuadros: {}", e))?);
        }
        Ok(Motor { g, superficies, ancho, alto, visible })
    }
}

struct Referencia {
    superficie: usize,
    frame_num: u32,
    larga: bool,
}

/// Junta los PES de un PID a partir de los paquetes de transporte.
#[derive(Default)]
pub struct Armador {
    pid: u16,
    pes: Vec<u8>,
    en_pes: bool,
    continuidad: Option<u8>,
}

impl Armador {
    pub fn nuevo(pid: u16) -> Armador {
        Armador { pid, ..Armador::default() }
    }

    /// Un paquete: el PES que quedó entero, y si se perdió algo.
    pub fn paquete(&mut self, p: &[u8; PAQUETE]) -> (Option<Vec<u8>>, bool) {
        let (mut entero, mut perdido) = (None, false);
        if pid_de(p) != self.pid {
            return (entero, perdido);
        }
        let Some((carga, inicio)) = carga(p) else { return (entero, perdido) };
        let n = p[3] & 0x0f;
        if let Some(antes) = self.continuidad {
            if n == antes {
                return (entero, perdido);
            }
            if n != (antes + 1) & 0x0f {
                (self.en_pes, perdido) = (false, true);
                self.pes.clear();
            }
        }
        self.continuidad = Some(n);
        if inicio {
            if self.en_pes && !self.pes.is_empty() {
                entero = Some(core::mem::take(&mut self.pes));
            }
            self.pes.clear();
            self.en_pes = true;
        }
        if self.en_pes {
            if self.pes.len() + carga.len() > TOPE {
                (self.en_pes, perdido) = (false, true);
                self.pes.clear();
            } else {
                self.pes.extend_from_slice(carga);
            }
        }
        (entero, perdido)
    }
}

/// La marca de presentación de un PES, si la trae, y dónde empieza su carga.
pub fn partes_pes(pes: &[u8]) -> Option<(u8, Option<u64>, &[u8])> {
    let [0, 0, 1, id, _, _, _, banderas, cabecera, ..] = *pes else { return None };
    let carga = pes.get(9 + usize::from(cabecera)..)?;
    let mut marca = None;
    if banderas & 0x80 != 0
        && cabecera >= 5
        && let Some(&[a, b, c, d, e]) = pes.get(9..14)
    {
        marca = Some(
            u64::from(a >> 1 & 7) << 30
                | u64::from(b) << 22
                | u64::from(c >> 1) << 15
                | u64::from(d) << 7
                | u64::from(e >> 1),
        );
    }
    Some((id, marca, carga))
}

/// La distancia con signo entre dos marcas de 33 bits.
pub fn desde(a: u64, b: u64) -> i64 {
    let d = (a.wrapping_sub(b) % MARCAS) as i64;
    if d > (MARCAS / 2) as i64 { d - MARCAS as i64 } else { d }
}

pub struct Reproductor {
    video: Video,
    norma: Norma,
    cortador: Cortador,
    armador: Armador,
    /// El flujo elemental que falta partir, y en qué byte empieza cada marca.
    es: Vec<u8>,
    marcas: VecDeque<(usize, u64)>,
    motor: Option<Motor>,
    h264: h264::Flujo,
    /// En MPEG-2 las dos últimas imágenes I o P; en H.264 las que sigan
    /// siendo referencia.
    referencias: Vec<Referencia>,
    /// Decodificadas, con su marca.
    listos: Vec<(u64, usize)>,
    ultima_marca: u64,
    /// Marca y momento desde los que se cuenta.
    reloj: Option<(u64, i64)>,
    /// Se perdió algo: no se muestra hasta un cuadro desde el que se pueda.
    perdido: bool,
    /// El último fallo, para mostrarlo.
    pub fallo: String,
    pub cuadros: u64,
}

impl Reproductor {
    /// `tipo` es el `stream_type` de la PMT.
    pub fn nuevo(video: Video, tipo: u8, pid: u16) -> Result<Reproductor, String> {
        let norma = match tipo {
            0x01 | 0x02 => Norma::Mpeg2,
            0x1b => Norma::H264,
            0x24 => return Err(String::from("este programa va en H.265: aquí todavía no se reproduce")),
            _ => return Err(format!("video de tipo {:#04x}: no se sabe reproducir", tipo)),
        };
        Ok(Reproductor {
            video,
            norma,
            cortador: Cortador::default(),
            armador: Armador::nuevo(pid),
            es: Vec::new(),
            marcas: VecDeque::new(),
            motor: None,
            h264: h264::Flujo::nuevo(),
            referencias: Vec::new(),
            listos: Vec::new(),
            ultima_marca: 0,
            reloj: None,
            perdido: true,
            fallo: String::new(),
            cuadros: 0,
        })
    }

    /// Paquetes de transporte tal como llegan. `Err` es un fallo del que no se
    /// sale (no hay quien decodifique).
    pub fn alimentar(&mut self, datos: &[u8]) -> Result<(), String> {
        let mut enteros = Vec::new();
        let (armador, perdido) = (&mut self.armador, &mut self.perdido);
        self.cortador.paquetes(datos, |p: &[u8; PAQUETE]| {
            let (entero, perdio) = armador.paquete(p);
            enteros.extend(entero);
            *perdido |= perdio;
        });
        for pes in enteros {
            self.paquete(&pes)?;
        }
        Ok(())
    }

    /// Cuándo (en el reloj de la máquina) toca qué marca.
    pub fn reloj(&self) -> Option<(u64, i64)> {
        self.reloj
    }

    /// Un PES entero: su marca y su carga.
    fn paquete(&mut self, pes: &[u8]) -> Result<(), String> {
        let Some((id, marca, carga)) = partes_pes(pes) else { return Ok(()) };
        if !(0xe0..=0xef).contains(&id) {
            return Ok(());
        }
        if let Some(marca) = marca {
            self.marcas.push_back((self.es.len(), marca));
        }
        self.es.extend_from_slice(carga);
        while let Some(fin) = limite(&self.es, self.norma) {
            let cuadro: Vec<u8> = self.es.drain(..fin).collect();
            let mut marca = None;
            while let Some(&(en, m)) = self.marcas.front() {
                if en >= fin {
                    break;
                }
                marca.get_or_insert(m);
                self.marcas.pop_front();
            }
            self.marcas.iter_mut().for_each(|x| x.0 -= fin);
            self.cuadro(&cuadro, marca)?;
        }
        if self.es.len() > TOPE {
            self.es.clear();
            self.marcas.clear();
            self.perdido = true;
        }
        Ok(())
    }

    fn cuadro(&mut self, datos: &[u8], marca: Option<u64>) -> Result<(), String> {
        let marca = marca.unwrap_or((self.ultima_marca + DURACION) % MARCAS);
        self.ultima_marca = marca;
        match self.norma {
            Norma::Mpeg2 => self.mpeg2(datos, marca),
            _ => self.avc(datos, marca),
        }
    }

    /// Una superficie que nadie necesite; si todas esperan su momento, se
    /// pierde la más antigua.
    fn libre(&mut self) -> Option<usize> {
        let cuantas = self.motor.as_ref()?.superficies.len();
        let libre = (0..cuantas).find(|&i| {
            !self.listos.iter().any(|x| x.1 == i) && !self.referencias.iter().any(|r| r.superficie == i)
        });
        libre.or_else(|| {
            let i = (0..self.listos.len()).find(|&i| !self.referencias.iter().any(|r| r.superficie == self.listos[i].1))?;
            Some(self.listos.remove(i).1)
        })
    }

    /// Deja el motor del tamaño del flujo.
    fn motor_para(&mut self, ancho: u32, alto: u32, visible: (u32, u32), referencias: u8) -> Result<(), String> {
        if self.motor.as_ref().is_some_and(|m| (m.ancho, m.alto) == (ancho, alto)) {
            return Ok(());
        }
        self.motor = None;
        self.referencias.clear();
        self.listos.clear();
        self.reloj = None;
        self.motor = Some(Motor::nuevo(&self.video, self.norma, ancho, alto, visible, referencias)?);
        Ok(())
    }

    fn decodificar(&mut self, datos: &[u8], destino: usize) -> bool {
        let Some(m) = &mut self.motor else { return false };
        let referencias: Vec<&Superficie> =
            self.referencias.iter().filter(|r| r.superficie != destino).filter_map(|r| m.superficies.get(r.superficie)).collect();
        let Some(d) = m.superficies.get(destino) else { return false };
        match m.g.decodificar(datos, d, &referencias) {
            Ok(()) => true,
            Err(e) => {
                self.fallo = format!("un cuadro no se pudo decodificar: {}", e);
                false
            }
        }
    }

    fn mpeg2(&mut self, datos: &[u8], marca: u64) -> Result<(), String> {
        let (mut tamano, mut tipo) = (None, 0);
        for u in unidades(datos) {
            match *u {
                // Cabecera de secuencia: 12 bits de ancho y 12 de alto.
                [0xb3, a, b, c, ..] => {
                    let ancho = u32::from(a) << 4 | u32::from(b >> 4);
                    let alto = u32::from(b & 0x0f) << 8 | u32::from(c);
                    tamano = Some((ancho, alto));
                }
                // Cabecera de imagen: 10 bits de orden y 3 de tipo.
                [0x00, _, b, ..] => tipo = b >> 3 & 7,
                _ => {}
            }
        }
        if let Some((ancho, alto)) = tamano {
            // Entrelazado, el alto va de 32 en 32.
            let codificado = (ancho.next_multiple_of(16), alto.next_multiple_of(32));
            self.motor_para(codificado.0, codificado.1, (ancho, alto), 2)?;
        }
        if self.motor.is_none() || !(1..=3).contains(&tipo) {
            return Ok(());
        }
        const I: u8 = 1;
        const B: u8 = 3;
        if self.perdido {
            if tipo != I {
                return Ok(());
            }
            self.referencias.clear();
            self.perdido = false;
        }
        if tipo == B && self.referencias.len() < 2 {
            return Ok(());
        }
        let Some(destino) = self.libre() else { return Ok(()) };
        if !self.decodificar(datos, destino) {
            self.perdido = tipo != B;
            return Ok(());
        }
        if tipo != B {
            self.referencias.push(Referencia { superficie: destino, frame_num: 0, larga: false });
            if self.referencias.len() > 2 {
                self.referencias.remove(0);
            }
        }
        self.listos.push((marca, destino));
        Ok(())
    }

    fn avc(&mut self, datos: &[u8], marca: u64) -> Result<(), String> {
        let empieza = unidades(datos).iter().any(|u| u.first().is_some_and(|c| matches!(c & 0x1f, 5 | 7)));
        if self.perdido && !empieza {
            return Ok(());
        }
        let c = match self.h264.cuadro(datos) {
            Ok(c) => c,
            Err(e) => {
                self.fallo = String::from(e);
                self.perdido = true;
                return Ok(());
            }
        };
        let (ancho, alto) = (c.sps.ancho(), c.sps.alto());
        // 1080 líneas viajan como 1088.
        let visible = (ancho, if alto == 1088 { 1080 } else { alto });
        self.motor_para(ancho, alto, visible, c.sps.max_num_ref_frames.clamp(1, 16))?;
        if c.idr || c.ordenes.iter().any(|o| matches!(o, Orden::Todo)) || self.perdido {
            self.referencias.clear();
        }
        self.perdido = false;
        let Some(destino) = self.libre() else { return Ok(()) };
        if !self.decodificar(datos, destino) {
            self.perdido = c.referencia;
            return Ok(());
        }
        self.listos.push((marca, destino));
        if !c.referencia {
            return Ok(());
        }
        let max = 1u32 << (u32::from(c.sps.log2_max_frame_num_minus4).min(12) + 4);
        let anterior = |diferencia: u32| (c.frame_num.wrapping_add(max).wrapping_sub(diferencia % max)) % max;
        let mut larga = c.idr_larga;
        for o in &c.ordenes {
            match *o {
                Orden::CortaFuera { diferencia } => {
                    let cual = anterior(diferencia);
                    self.referencias.retain(|r| r.larga || r.frame_num != cual);
                }
                Orden::CortaALarga { diferencia, .. } => {
                    let cual = anterior(diferencia);
                    self.referencias.iter_mut().filter(|r| r.frame_num == cual).for_each(|r| r.larga = true);
                }
                Orden::ActualLarga(_) => larga = true,
                Orden::TopeLargo(0) => self.referencias.retain(|r| !r.larga),
                Orden::TopeLargo(_) | Orden::Todo => {}
            }
        }
        self.referencias.push(Referencia { superficie: destino, frame_num: c.frame_num, larga });
        // La ventana que se desliza: sale la de corto plazo más antigua.
        while self.referencias.len() > usize::from(c.sps.max_num_ref_frames.clamp(1, 16)) {
            let i = self.referencias.iter().position(|r| !r.larga).unwrap_or(0);
            self.referencias.remove(i);
        }
        Ok(())
    }

    /// El cuadro que toca mostrar en `ahora`, en BGRX, con sus medidas.
    pub fn imagen(&mut self, ahora: i64) -> Option<(Vec<u32>, u32, u32)> {
        let primera = self.listos.first()?.0;
        let base = self.listos.iter().map(|x| x.0).min_by_key(|&m| desde(m, primera))?;
        let (marca, momento) = *self.reloj.get_or_insert((base, ahora + COLCHON_NS));
        let pasado = (ahora - momento) / 100_000 * 9;
        // Un salto de las marcas (cambio de programa o corte): se vuelve a contar.
        if (desde(base, marca) - pasado).abs() > 10 * 90_000 {
            self.reloj = Some((base, ahora));
            return None;
        }
        let mut cual: Option<(i64, usize)> = None;
        let mut i = 0;
        while i < self.listos.len() {
            let falta = desde(self.listos[i].0, marca) - pasado;
            if falta <= 0 || self.listos.len() > ESPERAN {
                let (_, superficie) = self.listos.remove(i);
                if cual.is_none_or(|c| falta > c.0) {
                    cual = Some((falta, superficie));
                }
            } else {
                i += 1;
            }
        }
        let (_, superficie) = cual?;
        let m = self.motor.as_ref()?;
        self.cuadros += 1;
        Some((a_bgrx(m.superficies.get(superficie)?, m.alto, m.visible)?, m.visible.0, m.visible.1))
    }

    /// Hay algo esperando su momento.
    pub fn esperando(&self) -> bool {
        !self.listos.is_empty()
    }
}

impl Drop for Reproductor {
    fn drop(&mut self) {
        if let Some(m) = &mut self.motor {
            for s in m.superficies.drain(..) {
                // La conexión del códec se cierra enseguida y se las lleva.
                let _ = m.g.cliente().destruir(s);
            }
        }
    }
}

/// Dónde acaba el primer cuadro de `es`, si ya empezó el siguiente.
fn limite(es: &[u8], norma: Norma) -> Option<usize> {
    let mut hay_imagen = false;
    // En MPEG-2 un cuadro pueden ser dos campos.
    let (mut campos, mut completo) = (0u8, true);
    let mut i = 0;
    while let Some(resto) = es.get(i..) {
        let n = resto.windows(3).position(|w| w == [0, 0, 1])?;
        let en = i + n;
        let codigo = *es.get(en + 3)?;
        // Los ceros de delante son del código.
        let corte = if en > 0 && es.get(en - 1) == Some(&0) { en - 1 } else { en };
        match norma {
            Norma::Mpeg2 => match codigo {
                0x00 | 0xb3 | 0xb8 if hay_imagen && completo => return Some(en),
                0x00 => hay_imagen = true,
                // Extensión de la imagen: su estructura (3 = un cuadro).
                0xb5 => {
                    let e = es.get(en + 4..en + 7)?;
                    if e[0] >> 4 == 8 {
                        if e[2] & 3 == 3 {
                            completo = true;
                        } else {
                            campos += 1;
                            completo = campos >= 2;
                        }
                    }
                }
                _ => {}
            },
            _ => {
                let tipo = codigo & 0x1f;
                if matches!(tipo, 1 | 5) {
                    // `first_mb_in_slice` 0 es un solo bit a uno.
                    let primera = es.get(en + 4)? & 0x80 != 0;
                    if hay_imagen && primera {
                        return Some(corte);
                    }
                    hay_imagen = true;
                } else if hay_imagen && matches!(tipo, 6..=9) {
                    return Some(corte);
                }
            }
        }
        i = en + 3;
    }
    None
}

/// Un cuadro NV12 de rango de televisión en BGRX; BT.709 en alta definición y
/// BT.601 si no.
fn a_bgrx(s: &Superficie, alto_codificado: u32, (ancho, alto): (u32, u32)) -> Option<Vec<u32>> {
    let paso = s.datos.paso as usize;
    let color = paso.checked_mul(alto_codificado as usize)?;
    let (ancho, alto) = (ancho as usize, alto as usize);
    if ancho == 0 || ancho.next_multiple_of(4) > paso || alto > alto_codificado as usize {
        return None;
    }
    let necesita = color.checked_add(paso.checked_mul(alto.div_ceil(2))?)?;
    if necesita as u64 > u64::from(s.datos.bytes) {
        return None;
    }
    let (rv, gu, gv, bu) = if alto >= 720 { (459, 55, 136, 541) } else { (409, 100, 208, 516) };
    let recorta = |v: i32| (v >> 8).clamp(0, 255) as u32;
    let mut salida = Vec::with_capacity(ancho * alto);
    for y in 0..alto {
        for x in (0..ancho).step_by(4) {
            let luma = s.palabra(y * paso + x).to_le_bytes();
            let uv = s.palabra(color + y / 2 * paso + x).to_le_bytes();
            for (i, &l) in luma.iter().enumerate().take(ancho - x) {
                let c = 298 * (i32::from(l) - 16) + 128;
                let (u, v) = (i32::from(uv[i & 2]) - 128, i32::from(uv[(i & 2) + 1]) - 128);
                let (r, g, b) = (recorta(c + rv * v), recorta(c - gu * u - gv * v), recorta(c + bu * u));
                salida.push(0xff00_0000 | r << 16 | g << 8 | b);
            }
        }
    }
    Some(salida)
}
