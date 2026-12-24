//! La pantalla: quién es su dueño, el modo, la superficie a la vista (y que el
//! núcleo sepa cuál es, para seguir viéndose si cae), planos, cursor, gama,
//! audio de la salida y conexión de monitores.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::interfaz::{CLON_REBANADA, InfoPantalla};
use nv::tiempo::Instante;
use nv::{Error, Manija, Memoria};

use super::Servicio;
use super::enlace::{Conector, falta};
use super::peticiones::Fallo;
use crate::audio;
use crate::base::memoria::{BuferSistema, BuferVideo};
use crate::edid::Edid;
use crate::interfaz::{Bufer, FormatoPixel, MemoriaVideo, Modo, Superficie as SuperficieGpu};
use crate::pantalla::SalidaActiva;
use crate::protocolo::{
    ConectorRed, CuerpoModo, CuerpoPlano, CuerpoSuperficie, ENTRADAS_GAMA, EstadoRed, ModoRed, SuperficieRed, evento,
    formato,
};

/// Lado máximo de una superficie.
const LADO_MAXIMO: u32 = 16384;
/// El paso de una superficie es múltiplo de esto (lo pide el motor).
const PASO: u32 = 256;
/// Cuántos puntos se miran, por lado, para saber si una superficie tiene algo.
const MUESTRAS: u32 = 48;

#[derive(Clone)]
pub enum Almacen {
    Video(Rc<BuferVideo>),
    Sistema(Rc<BuferSistema>),
}

impl Almacen {
    pub fn bufer(&self) -> Rc<dyn Bufer> {
        match self {
            Almacen::Video(b) => b.clone(),
            Almacen::Sistema(b) => b.clone(),
        }
    }
}

/// Una superficie o un búfer de una conexión.
pub struct Superficie {
    /// Clave de la conexión que la creó.
    pub duena: u64,
    pub datos: SuperficieRed,
    pub formato: FormatoPixel,
    pub almacen: Almacen,
}

impl Superficie {
    pub fn gpu(&self) -> SuperficieGpu {
        SuperficieGpu {
            direccion: self.datos.direccion,
            ancho: self.datos.ancho,
            alto: self.datos.alto,
            paso: self.datos.paso,
            formato: self.formato,
        }
    }
}

/// Lo fijado por una dueña.
#[derive(Clone, Copy)]
pub struct Fijado {
    conector: usize,
    modo: Modo,
    salida: SalidaActiva,
}

#[derive(Default)]
pub struct Salida {
    /// La conexión dueña y la manija de la pantalla del núcleo (mientras la
    /// tiene, la consola no dibuja).
    pub duena: Option<(u64, Memoria)>,
    fijado: Option<Fijado>,
    /// La superficie que muestra el plano principal.
    visible: Option<u32>,
    plano: Option<u32>,
    cursor: Option<u32>,
    apagada: bool,
    /// Salida con el audio encendido, lo que pasó (0 sin encender, 1
    /// encendido, 2 falló) y por qué.
    audio: Option<SalidaActiva>,
    pub audio_estado: u32,
    audio_fallo: String,
    /// Qué conectores tenían monitor la última vez.
    conectados: Vec<bool>,
}

impl Salida {
    pub fn es_de(&self, clave: u64) -> bool {
        self.duena.as_ref().is_some_and(|d| d.0 == clave)
    }

    pub fn usa(&self, superficie: u32) -> bool {
        [self.visible, self.plano, self.cursor].contains(&Some(superficie))
    }
}

fn formato_de(f: u32) -> Option<FormatoPixel> {
    match f {
        formato::XRGB8888 => Some(FormatoPixel::Xrgb8888),
        formato::ARGB8888 => Some(FormatoPixel::Argb8888),
        formato::XRGB2101010 => Some(FormatoPixel::Xrgb2101010),
        _ => None,
    }
}

/// Cómo describe el núcleo una superficie que se ve con `modo`.
fn info_nucleo(s: &Superficie, modo: &Modo) -> InfoPantalla {
    let (formato, mascaras) = match s.formato {
        // En memoria, azul primero.
        FormatoPixel::Xrgb8888 | FormatoPixel::Argb8888 => (1, [0; 4]),
        FormatoPixel::Xrgb2101010 => (2, [0x3ff0_0000, 0x000f_fc00, 0x0000_03ff, 0xc000_0000]),
    };
    InfoPantalla {
        ancho: modo.ancho,
        alto: modo.alto,
        pixeles_por_linea: s.datos.paso / 4,
        formato,
        mascaras,
        tamano: u64::from(s.datos.paso) * u64::from(modo.alto),
    }
}

/// Dos modos que se programan igual.
fn mismo_modo(a: &Modo, b: &Modo) -> bool {
    (a.ancho, a.alto, a.reloj_khz, a.h_total, a.v_total, a.entrelazado)
        == (b.ancho, b.alto, b.reloj_khz, b.h_total, b.v_total, b.entrelazado)
}

impl Servicio {
    // --- Superficies ---------------------------------------------------------------------

    pub fn crear_superficie(&mut self, clave: u64, c: CuerpoSuperficie) -> Result<u32, Fallo> {
        let formato = formato_de(c.formato).ok_or_else(|| Fallo::argumento(format!("formato {} desconocido", c.formato)))?;
        if c.ancho == 0 || c.alto == 0 || c.ancho > LADO_MAXIMO || c.alto > LADO_MAXIMO {
            return Err(Fallo::argumento(format!("superficie de {}×{}: cada lado va de 1 a {}", c.ancho, c.alto, LADO_MAXIMO)));
        }
        let paso = (c.ancho * 4).next_multiple_of(PASO);
        self.reservar(clave, u64::from(paso) * u64::from(c.alto), c.sistema != 0, (c.ancho, c.alto, paso), formato)
    }

    /// Un búfer sin forma, para órdenes, sombreadores y datos.
    pub fn crear_bufer(&mut self, clave: u64, bytes: u64, sistema: bool) -> Result<u32, Fallo> {
        if bytes == 0 || bytes > 1 << 30 {
            return Err(Fallo::argumento(format!("búfer de {} bytes: va de 1 byte a 1 GiB", bytes)));
        }
        let ancho = bytes.div_ceil(4) as u32;
        self.reservar(clave, bytes, sistema, (ancho, 1, ancho * 4), FormatoPixel::Xrgb8888)
    }

    fn reservar(
        &mut self,
        clave: u64,
        bytes: u64,
        sistema: bool,
        (ancho, alto, paso): (u32, u32, u32),
        formato: FormatoPixel,
    ) -> Result<u32, Fallo> {
        let e = self.equipo.as_mut().ok_or_else(|| Fallo::from(falta("la gráfica")))?;
        let (almacen, direccion, largo) = if sistema {
            let b = e.memorias.reservar_sistema(bytes as usize, 4096).map_err(Fallo::memoria)?;
            let (d, l) = (b.direccion(), b.largo() as u64);
            (Almacen::Sistema(Rc::new(b)), d, l)
        } else {
            let b = e.memorias.reservar_video(bytes as usize, 4096).map_err(Fallo::memoria)?;
            let (d, l) = (b.direccion(), b.largo() as u64);
            (Almacen::Video(Rc::new(b)), d, l)
        };
        let id = self.siguiente_superficie;
        self.siguiente_superficie += 1;
        let datos = SuperficieRed {
            id,
            ancho,
            alto,
            paso,
            formato: match formato {
                FormatoPixel::Xrgb8888 => formato::XRGB8888,
                FormatoPixel::Argb8888 => formato::ARGB8888,
                FormatoPixel::Xrgb2101010 => formato::XRGB2101010,
            },
            sistema: u32::from(sistema),
            bytes: largo,
            desplazamiento: 0,
            direccion,
        };
        self.superficies.insert(id, Superficie { duena: clave, datos, formato, almacen });
        Ok(id)
    }

    /// La parte de memoria de una superficie, para mandársela a su dueño.
    pub fn compartir(&self, id: u32) -> Result<(SuperficieRed, Manija), Fallo> {
        let s = self.superficies.get(&id).ok_or_else(|| Fallo::argumento(format!("no existe la superficie {}", id)))?;
        let e = self.equipo.as_ref().ok_or_else(|| Fallo::from(falta("la gráfica")))?;
        let rebanada = match &s.almacen {
            Almacen::Video(b) => e.memorias.vram.memoria().clonar(CLON_REBANADA, b.desplazamiento(), s.datos.bytes),
            Almacen::Sistema(b) => {
                let (memoria, desde) = b.memoria();
                memoria.clonar(CLON_REBANADA, desde, s.datos.bytes)
            }
        };
        let rebanada = rebanada.map_err(|e| Fallo::nucleo("MemoriaClonar", e))?;
        Ok((s.datos, rebanada.en_manija()))
    }

    /// La superficie `id` de la conexión `clave`.
    pub fn superficie(&self, clave: u64, id: u32) -> Result<&Superficie, Fallo> {
        self.superficies
            .get(&id)
            .filter(|s| s.duena == clave)
            .ok_or_else(|| Fallo::argumento(format!("la conexión no tiene la superficie {}", id)))
    }

    pub fn destruir(&mut self, clave: u64, id: u32) -> Result<(), Fallo> {
        self.superficie(clave, id)?;
        if self.salida.usa(id) {
            return Err(Fallo::nuevo(Error::Ocupado, format!("la superficie {} se está mostrando", id)));
        }
        // Lo mandado a la gráfica puede seguir usándola, y la pantalla puede
        // no haber pasado todavía a la siguiente.
        self.terminar_aceleracion();
        self.terminar_cambio()?;
        self.superficies.remove(&id);
        Ok(())
    }

    /// Que la pantalla ya no lea ninguna superficie anterior.
    pub fn terminar_cambio(&mut self) -> Result<(), Fallo> {
        if self.salida.apagada {
            return Ok(());
        }
        let Some(salida) = self.salida_actual() else { return Ok(()) };
        match self.equipo.as_ref().and_then(|e| e.pantalla.as_ref().map(|p| (e, p))) {
            Some((e, p)) => Ok(p.terminar_cambio(&*e.regs, &salida)?),
            None => Ok(()),
        }
    }

    // --- Conectores y modos --------------------------------------------------------------

    fn conectores_actuales(&self) -> Result<Vec<Conector>, Fallo> {
        let e = self.equipo.as_ref().ok_or_else(|| Fallo::from(falta("la gráfica")))?;
        let p = e.pantalla.as_ref().ok_or_else(|| Fallo::from(falta("la pantalla")))?;
        Ok(p.conectores(&*e.regs))
    }

    pub fn mirar_conectores(&mut self) {
        if let Ok(c) = self.conectores_actuales() {
            self.salida.conectados = c.iter().map(|c| c.conectado).collect();
        }
    }

    /// Avisa lo que se conectó o desconectó; si volvió el monitor del modo
    /// fijado, se le vuelve a programar.
    pub fn revisar_conectores(&mut self) {
        if !self.suscritos(evento::CONEXION) && self.salida.duena.is_none() {
            return;
        }
        let Ok(c) = self.conectores_actuales() else { return };
        let ahora: Vec<bool> = c.iter().map(|c| c.conectado).collect();
        let antes = core::mem::replace(&mut self.salida.conectados, ahora.clone());
        for (i, &conectado) in ahora.iter().enumerate() {
            if antes.get(i) == Some(&conectado) {
                continue;
            }
            self.avisar(evento::CONEXION, i as u32, u64::from(conectado));
            if conectado && self.salida.fijado.is_some_and(|f| f.conector == i) {
                self.reponer_pantalla();
            }
        }
    }

    pub fn conectores(&mut self) -> Result<Vec<ConectorRed>, Fallo> {
        let activo = self.salida_actual().map(|s| s.conector);
        let apagada = self.salida.apagada;
        Ok(self
            .conectores_actuales()?
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let mut r = ConectorRed {
                    id: i as u32,
                    tipo: c.tipo,
                    conectado: u32::from(c.conectado),
                    activo: u32::from(!apagada && activo == Some(i)),
                    ..ConectorRed::default()
                };
                let nombre = format!("{}-{}", crate::protocolo::tipo_conector::nombre(c.tipo), i + 1);
                administrador::fijar_texto(&mut r.nombre, &nombre);
                r
            })
            .collect())
    }

    pub fn edid(&mut self, conector: usize) -> Result<Vec<u8>, Fallo> {
        let e = self.equipo.as_ref().ok_or_else(|| Fallo::from(falta("la gráfica")))?;
        let p = e.pantalla.as_ref().ok_or_else(|| Fallo::from(falta("la pantalla")))?;
        Ok(p.leer_edid(&*e.regs, conector)?)
    }

    fn monitor(&mut self, conector: usize) -> Result<Edid, Fallo> {
        let bytes = self.edid(conector)?;
        Ok(Edid::leer(&bytes)?)
    }

    pub fn modos(&mut self, conector: usize) -> Result<Vec<ModoRed>, Fallo> {
        Ok(self.monitor(conector)?.modos().iter().map(ModoRed::from).collect())
    }

    pub fn estado(&mut self, clave: u64) -> Result<EstadoRed, Fallo> {
        let actual = self.salida_actual();
        let e = self.equipo.as_ref().ok_or_else(|| Fallo::from(falta("la gráfica")))?;
        let p = e.pantalla.as_ref().ok_or_else(|| Fallo::from(falta("la pantalla")))?;
        let (firmware, modo_firmware) = (p.estado_actual(), p.modo_actual());
        let mut r = EstadoRed {
            duena: match &self.salida.duena {
                Some((d, _)) if *d == clave => 1,
                Some(_) => 2,
                None => 0,
            },
            ..EstadoRed::default()
        };
        if let Some(s) = actual {
            r.conector = s.conector as u32;
            r.hdmi = u32::from(s.hdmi);
            r.encendida = u32::from(!self.salida.apagada);
        }
        match (self.salida.fijado, firmware) {
            (Some(f), _) => {
                r.modo = ModoRed::from(&f.modo);
                if let Some(s) = self.salida.visible.and_then(|id| self.superficies.get(&id)) {
                    r.direccion = s.datos.direccion;
                    if s.duena == clave {
                        r.superficie = s.datos.id;
                    }
                }
            }
            (None, Some((modo, s))) => {
                r.modo = ModoRed::from(&modo);
                r.direccion = s.direccion;
            }
            // Se sabe el modo aunque no se sepa describir la imagen.
            (None, None) => {
                if let Some(modo) = modo_firmware {
                    r.modo = ModoRed::from(&modo);
                }
            }
        }
        Ok(r)
    }

    // --- Dueño de la pantalla ------------------------------------------------------------

    pub fn tomar(&mut self, clave: u64) -> Result<(), Fallo> {
        match &self.salida.duena {
            Some((d, _)) if *d == clave => return Ok(()),
            Some(_) => return Err(Fallo::nuevo(Error::Ocupado, String::from("la pantalla es de otra conexión"))),
            None => {}
        }
        if !self.equipo.as_ref().is_some_and(|e| e.pantalla.is_some()) {
            return Err(falta("la pantalla").into());
        }
        let recurso = self
            .recurso_pantalla
            .as_ref()
            .ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, String::from("el proceso no recibió el recurso de pantalla")))?;
        // Desde aquí la consola del núcleo no dibuja.
        let (consola, _) = recurso.pantalla().map_err(|e| Fallo::nucleo("PantallaObtener", e))?;
        self.salida.duena = Some((clave, consola));
        Ok(())
    }

    pub fn exigir_duena(&self, clave: u64) -> Result<(), Fallo> {
        if self.salida.es_de(clave) {
            Ok(())
        } else {
            Err(Fallo::nuevo(Error::EstadoIncorrecto, String::from("la conexión no es la dueña de la pantalla (TOMAR)")))
        }
    }

    /// Restaura lo que dejó el firmware y devuelve la consola al núcleo.
    pub fn liberar_pantalla(&mut self) {
        if self.salida.duena.is_none() {
            return;
        }
        self.apagar_audio();
        self.rearmar_vsync();
        if let Some(e) = self.equipo.as_mut() {
            if let (Some(p), Some(atom)) = (e.pantalla.as_mut(), e.atom.as_mut()) {
                let mut fallos = Vec::new();
                if let Some(s) = self.salida.fijado.map(|f| f.salida) {
                    if self.salida.cursor.is_some() {
                        fallos.extend(p.cursor(&*e.regs, &s, None).err().map(|f| format!("apagar el cursor: {}", f)));
                    }
                    if self.salida.plano.is_some() {
                        fallos.extend(p.plano(&*e.regs, &s, None).err().map(|f| format!("apagar el plano: {}", f)));
                    }
                }
                fallos.extend(p.restaurar(&*e.regs, atom).err().map(|f| format!("restaurar la pantalla: {}", f)));
                for f in fallos {
                    self.anotar(format!("FALLO al {}", f));
                }
            }
        }
        // Primero el núcleo vuelve a la imagen del firmware; al soltar la
        // manija la consola redibuja en ella.
        if let Some(r) = &self.recurso_pantalla {
            if let Err(e) = r.cambiar_pantalla(None) {
                self.anotar(format!("FALLO PantallaCambiar(0): {:?} ({})", e, e.nombre()));
            }
        }
        self.salida.duena = None;
        self.salida.fijado = None;
        self.salida.visible = None;
        self.salida.plano = None;
        self.salida.cursor = None;
        self.salida.apagada = false;
        self.asegurar_imagen();
        self.encender_audio();
    }

    /// Con la consola del núcleo ya dibujada en la imagen del firmware: si la
    /// pantalla quedó en negro, la enciende de nuevo.
    fn asegurar_imagen(&mut self) {
        let Some(e) = self.equipo.as_mut() else { return };
        let (Some(p), Some(atom)) = (e.pantalla.as_mut(), e.atom.as_mut()) else { return };
        match p.asegurar_imagen(&*e.regs, atom) {
            Ok(None) => {}
            Ok(Some(que)) => self.anotar(format!("pantalla: {}", que)),
            Err(f) => self.anotar(format!("FALLO la pantalla no se ve: {}", f)),
        }
    }

    /// Tras fijar un modo: si la superficie tiene algo que mostrar y lo que sale
    /// es todo negro, enciende de nuevo la salida, y si sigue negra lo dice en
    /// vez de darlo por hecho (E-272).
    fn exigir_imagen(&mut self, id: u32) -> Result<(), Fallo> {
        let Some(s) = self.superficies.get(&id) else { return Ok(()) };
        let Almacen::Video(bufer) = &s.almacen else { return Ok(()) };
        let (base, d) = (bufer.puntero(), &s.datos);
        let visible = |x: u32, y: u32| {
            let lugar = y as usize * d.paso as usize + x as usize * 4;
            // SEGURIDAD: `x` e `y` caen dentro de la superficie, que ocupa
            // `paso * alto` bytes de este búfer, mapeado mientras exista.
            unsafe { core::ptr::read_volatile(base.add(lugar).cast::<u32>()) & 0x00ff_ffff != 0 }
        };
        // Al centro de cada cuadro de la cuadrícula.
        let punto = |i: u32, lado: u32| (u64::from(2 * i + 1) * u64::from(lado) / u64::from(2 * MUESTRAS)) as u32;
        if !(0..MUESTRAS).any(|j| (0..MUESTRAS).any(|i| visible(punto(i, d.ancho), punto(j, d.alto)))) {
            return Ok(());
        }
        let Some(e) = self.equipo.as_mut() else { return Ok(()) };
        let (Some(p), Some(atom)) = (e.pantalla.as_mut(), e.atom.as_mut()) else { return Ok(()) };
        match p.asegurar_imagen(&*e.regs, atom) {
            Ok(None) => Ok(()),
            Ok(Some(que)) => {
                self.anotar(format!("pantalla: al fijar el modo, {}", que));
                Ok(())
            }
            Err(f) => {
                let registros = p.informe(&*e.regs);
                self.anotar(format!("FALLO la imagen fijada no se ve: {}", f));
                Err(Fallo::nuevo(Error::Hardware, format!("la imagen no sale por la pantalla: {}\n{}", f, registros)))
            }
        }
    }

    /// Le dice al núcleo cuál es la imagen a la vista, para que la consola y la
    /// pantalla de fallo salgan en ella.
    fn informar_nucleo(&mut self, id: u32, modo: &Modo) {
        let (Some(recurso), Some(s), Some(e)) = (&self.recurso_pantalla, self.superficies.get(&id), &self.equipo) else {
            return;
        };
        let Almacen::Video(bufer) = &s.almacen else { return };
        let info = info_nucleo(s, modo);
        if let Err(error) = recurso.cambiar_pantalla(Some((e.memorias.vram.memoria(), bufer.desplazamiento(), &info))) {
            let texto = format!(
                "FALLO PantallaCambiar({}×{}, {:#x}): {:?} ({}); si el núcleo cae, no se verá",
                info.ancho,
                info.alto,
                bufer.desplazamiento(),
                error,
                error.nombre()
            );
            self.anotar(texto);
        }
    }

    /// Comprueba que una superficie se puede mostrar con `modo`.
    fn para_mostrar(&self, clave: u64, id: u32, modo: &Modo) -> Result<SuperficieGpu, Fallo> {
        let s = self.superficie(clave, id)?;
        if s.datos.sistema != 0 {
            return Err(Fallo::argumento(format!("la superficie {} está en memoria del sistema: no se puede mostrar", id)));
        }
        if s.datos.ancho < modo.ancho || s.datos.alto < modo.alto {
            return Err(Fallo::argumento(format!(
                "la superficie {} mide {}×{} y el modo {}×{}",
                id, s.datos.ancho, s.datos.alto, modo.ancho, modo.alto
            )));
        }
        Ok(s.gpu())
    }

    pub fn fijar_modo(&mut self, clave: u64, conector: usize, c: CuerpoModo) -> Result<u32, Fallo> {
        self.exigir_duena(clave)?;
        let modo = Modo::from(&c.modo);
        let monitor = self.monitor(conector);
        let firmware = self.equipo.as_ref().and_then(|e| e.pantalla.as_ref()).and_then(|p| p.modo_actual());
        let declarado = monitor.as_ref().is_ok_and(|m| m.modos().iter().any(|d| mismo_modo(d, &modo)))
            || firmware.is_some_and(|m| mismo_modo(&m, &modo));
        if !declarado {
            let motivo = match &monitor {
                Ok(_) => String::from("el monitor no lo declara"),
                Err(e) => format!("no se pudo leer el monitor: {}", e.texto),
            };
            return Err(Fallo::argumento(format!("modo {}×{} a {} kHz: {}", modo.ancho, modo.alto, modo.reloj_khz, motivo)));
        }
        let id = match c.superficie {
            0 => self.crear_superficie(
                clave,
                CuerpoSuperficie { ancho: modo.ancho, alto: modo.alto, formato: formato::XRGB8888, sistema: 0 },
            )?,
            id => id,
        };
        let superficie = self.para_mostrar(clave, id, &modo)?;
        self.apagar_audio();
        self.rearmar_vsync();
        let e = self.equipo.as_mut().ok_or_else(|| Fallo::from(falta("la gráfica")))?;
        let (Some(p), Some(atom)) = (e.pantalla.as_mut(), e.atom.as_mut()) else {
            return Err(falta("la pantalla").into());
        };
        // La pantalla lee la memoria directamente: que ya esté lo escrito.
        e.memorias.vaciar_hdp();
        let resultado = p.fijar_modo(&*e.regs, atom, conector, &modo, &superficie, monitor.as_ref().ok());
        match resultado {
            Ok(salida) => {
                self.salida.fijado = Some(Fijado { conector, modo, salida });
                self.salida.visible = Some(id);
                self.salida.apagada = false;
                self.informar_nucleo(id, &modo);
                let vista = self.exigir_imagen(id);
                // El monitor ya se leyó: leerlo por I2C cuesta decenas de ms.
                self.encender_audio_con(monitor.ok());
                vista.map(|()| id)
            }
            Err(f) => {
                // La pantalla volvió sola a lo anterior: el audio también.
                self.encender_audio();
                Err(f.into())
            }
        }
    }

    fn fijado(&self, clave: u64) -> Result<Fijado, Fallo> {
        self.exigir_duena(clave)?;
        self.salida
            .fijado
            .ok_or_else(|| Fallo::nuevo(Error::EstadoIncorrecto, String::from("primero se fija un modo (FIJAR_MODO)")))
    }

    pub fn mostrar(&mut self, clave: u64, id: u32, en_vsync: bool) -> Result<i64, Fallo> {
        let f = self.fijado(clave)?;
        let superficie = self.para_mostrar(clave, id, &f.modo)?;
        let e = self.equipo.as_mut().ok_or_else(|| Fallo::from(falta("la gráfica")))?;
        let p = e.pantalla.as_mut().ok_or_else(|| Fallo::from(falta("la pantalla")))?;
        e.memorias.vaciar_hdp();
        p.cambiar_superficie(&*e.regs, &f.salida, &superficie, en_vsync)?;
        self.salida.visible = Some(id);
        let instante = Instante::ahora().como_ns();
        self.informar_nucleo(id, &f.modo);
        Ok(instante)
    }

    pub fn plano(&mut self, clave: u64, id: u32, c: CuerpoPlano) -> Result<(), Fallo> {
        let f = self.fijado(clave)?;
        let superficie = match id {
            0 => None,
            id => Some(self.para_mostrar(clave, id, &Modo { ancho: 0, alto: 0, ..f.modo })?),
        };
        let e = self.equipo.as_mut().ok_or_else(|| Fallo::from(falta("la gráfica")))?;
        let p = e.pantalla.as_mut().ok_or_else(|| Fallo::from(falta("la pantalla")))?;
        p.plano(&*e.regs, &f.salida, superficie.as_ref().map(|s| (s, &c)))?;
        self.salida.plano = (id != 0).then_some(id);
        Ok(())
    }

    pub fn cursor(&mut self, clave: u64, id: u32, punto: (u32, u32)) -> Result<(), Fallo> {
        let f = self.fijado(clave)?;
        let forma = match id {
            0 => None,
            id => Some(self.para_mostrar(clave, id, &Modo { ancho: 0, alto: 0, ..f.modo })?),
        };
        let e = self.equipo.as_mut().ok_or_else(|| Fallo::from(falta("la gráfica")))?;
        let p = e.pantalla.as_mut().ok_or_else(|| Fallo::from(falta("la pantalla")))?;
        p.cursor(&*e.regs, &f.salida, forma.as_ref().map(|s| (s, punto)))?;
        self.salida.cursor = (id != 0).then_some(id);
        Ok(())
    }

    pub fn mover_cursor(&mut self, clave: u64, x: i32, y: i32) -> Result<(), Fallo> {
        let f = self.fijado(clave)?;
        let e = self.equipo.as_mut().ok_or_else(|| Fallo::from(falta("la gráfica")))?;
        let p = e.pantalla.as_mut().ok_or_else(|| Fallo::from(falta("la pantalla")))?;
        Ok(p.mover_cursor(&*e.regs, &f.salida, x, y)?)
    }

    pub fn gama(&mut self, clave: u64, bytes: &[u8]) -> Result<(), Fallo> {
        let f = self.fijado(clave)?;
        let tabla = match bytes.len() {
            0 => None,
            n if n == ENTRADAS_GAMA * 6 => {
                let mut tabla = [[0u16; 3]; ENTRADAS_GAMA];
                for (i, e) in tabla.iter_mut().enumerate() {
                    for (c, v) in e.iter_mut().enumerate() {
                        let p = i * 6 + c * 2;
                        *v = u16::from_le_bytes([bytes[p], bytes[p + 1]]);
                    }
                }
                Some(tabla)
            }
            n => return Err(Fallo::argumento(format!("tabla de gama de {} bytes: son {} o ninguno", n, ENTRADAS_GAMA * 6))),
        };
        let e = self.equipo.as_mut().ok_or_else(|| Fallo::from(falta("la gráfica")))?;
        let p = e.pantalla.as_mut().ok_or_else(|| Fallo::from(falta("la pantalla")))?;
        Ok(p.gama(&*e.regs, &f.salida, tabla.as_ref())?)
    }

    /// La salida encendida: la del modo fijado o la del firmware.
    pub fn salida_actual(&self) -> Option<SalidaActiva> {
        match self.salida.fijado {
            Some(f) => Some(f.salida),
            None => self.equipo.as_ref().and_then(|e| e.pantalla.as_ref()).and_then(|p| p.salida_actual()),
        }
    }

    pub fn esperar_vsync(&mut self) -> Result<i64, Fallo> {
        if self.salida.apagada {
            return Err(Fallo::nuevo(Error::EstadoIncorrecto, String::from("la salida está apagada")));
        }
        let salida = self.salida_actual().ok_or_else(|| Fallo::nuevo(Error::EstadoIncorrecto, String::from("no hay ninguna salida encendida")))?;
        let e = self.equipo.as_mut().ok_or_else(|| Fallo::from(falta("la gráfica")))?;
        let p = e.pantalla.as_mut().ok_or_else(|| Fallo::from(falta("la pantalla")))?;
        p.esperar_vsync(&*e.regs, &salida)?;
        Ok(Instante::ahora().como_ns())
    }

    pub fn apagar(&mut self, clave: u64) -> Result<(), Fallo> {
        let f = self.fijado(clave)?;
        self.apagar_audio();
        self.rearmar_vsync();
        let e = self.equipo.as_mut().ok_or_else(|| Fallo::from(falta("la gráfica")))?;
        let (Some(p), Some(atom)) = (e.pantalla.as_mut(), e.atom.as_mut()) else {
            return Err(falta("la pantalla").into());
        };
        p.apagar(&*e.regs, atom, &f.salida)?;
        self.salida.apagada = true;
        Ok(())
    }

    /// Vuelve a programar lo que se veía (tras dormir o reconectar el
    /// monitor). Dice si pudo.
    pub fn reponer_pantalla(&mut self) -> bool {
        self.rearmar_vsync();
        self.apagar_audio();
        let Some(e) = self.equipo.as_mut() else { return true };
        let (Some(p), Some(atom)) = (e.pantalla.as_mut(), e.atom.as_mut()) else { return true };
        let resultado = match (self.salida.fijado, self.salida.visible.and_then(|id| self.superficies.get(&id))) {
            (Some(f), Some(s)) if !self.salida.apagada => {
                p.fijar_modo(&*e.regs, atom, f.conector, &f.modo, &s.gpu(), None).map(|salida| {
                    self.salida.fijado = Some(Fijado { salida, ..f });
                })
            }
            (Some(_), _) => Ok(()),
            (None, _) => p.restaurar(&*e.regs, atom),
        };
        let bien = match resultado {
            Ok(()) => true,
            Err(f) => {
                self.anotar(format!("FALLO al reponer la pantalla: {}", f));
                false
            }
        };
        if let (Some(f), Some(id)) = (self.salida.fijado, self.salida.visible) {
            self.informar_nucleo(id, &f.modo);
        }
        self.encender_audio();
        bien
    }

    pub fn salida_apagada(&self) -> bool {
        self.salida.apagada
    }

    /// Las comprobaciones de la pantalla dejan lo del firmware: se vuelve a lo
    /// que la dueña había fijado (sin plano ni cursor, que quedaron quitados).
    pub fn tras_probar_pantalla(&mut self) {
        self.salida.plano = None;
        self.salida.cursor = None;
        self.reponer_pantalla();
    }

    // --- Audio de la salida --------------------------------------------------------------

    pub fn apagar_audio(&mut self) {
        let Some(salida) = self.salida.audio.take() else { return };
        if let Some(e) = &self.equipo {
            audio::apagar(&*e.regs, &salida);
        }
        self.salida.audio_estado = 0;
    }

    /// Prepara el audio de la salida encendida si su monitor lo declara.
    pub fn encender_audio(&mut self) {
        self.encender_audio_con(None);
    }

    /// Igual, con el monitor de esa salida si esta petición ya lo leyó.
    fn encender_audio_con(&mut self, leido: Option<Edid>) {
        self.apagar_audio();
        self.salida.audio_fallo.clear();
        let Some(salida) = self.salida_actual() else { return };
        let Some(monitor) = leido.or_else(|| self.monitor(salida.conector).ok()) else { return };
        let Some(audio_monitor) = monitor.audio() else { return };
        if !salida.hdmi && !salida.dp {
            // No es un fallo: así enciende la salida el firmware.
            self.salida.audio_fallo = String::from("sin encender: la señal es DVI, que no lleva sonido; al fijar un modo sale como HDMI");
            return;
        }
        let Some(e) = &self.equipo else { return };
        match audio::encender(&*e.regs, &salida, &audio_monitor) {
            Ok(()) => {
                self.salida.audio = Some(salida);
                self.salida.audio_estado = 1;
            }
            Err(f) => {
                self.salida.audio_estado = 2;
                self.salida.audio_fallo = format!("{}", f);
                self.anotar(format!("FALLO audio de la salida: {}", f));
            }
        }
    }

    /// La salida que puede sonar: (conector, salida, monitor).
    pub fn salida_con_audio(&mut self) -> Option<(SalidaActiva, Edid)> {
        let salida = self.salida_actual()?;
        let monitor = self.monitor(salida.conector).ok()?;
        monitor.audio().is_some().then_some((salida, monitor))
    }

    pub fn informe_salida(&self) -> String {
        let mut s = match (&self.salida.duena, self.salida.fijado) {
            (None, _) => String::from("pantalla: sin dueña (lo que dejó el firmware)\n"),
            (Some((d, _)), None) => format!("pantalla: de la conexión {}, todavía sin modo\n", d),
            (Some((d, _)), Some(f)) => format!(
                "pantalla: de la conexión {}, {}×{} en el conector {}, superficie {:?}{}\n",
                d,
                f.modo.ancho,
                f.modo.alto,
                f.conector,
                self.salida.visible,
                if self.salida.apagada { ", apagada" } else { "" }
            ),
        };
        s.push_str(&format!(
            "audio de la salida: {}\n",
            match self.salida.audio_estado {
                1 => "encendido",
                _ if !self.salida.audio_fallo.is_empty() => self.salida.audio_fallo.as_str(),
                _ => "sin encender (la salida no lo declara o no hay salida)",
            }
        ));
        s
    }
}
