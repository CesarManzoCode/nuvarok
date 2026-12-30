//! La gráfica como la ve el servicio `video`: sus búferes, sus pantallas por
//! número de conector, las operaciones 2D, los clientes, las interrupciones y
//! la energía. Qué hace cada parte del chip está en su bloque.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::Cell;

use biblioteca as nv;
use controlador::familias::Comun;
use controlador::familias::camara::PuertaIsp;
use controlador::remoto::acpi::FuenteGpio;
use controlador::familias::video::cuadro::Cuadro;
use controlador::familias::video::{
    AudioMonitor, BuferCreado, CambioPantalla, Capacidades, CapacidadCodec, ClasePlano, Codificacion, Codificado, Codificar, Comprobacion,
    ControladorVideo, Cuando, Decodificar, Donde, Encendida, Encender, EnPantalla, EstadoConector, EstadoMemoria, EstadoPlano, EstadoTrabajo, Formato, FormaCursor, Gama, Giro,
    LimitePotencia, Medidas, MezclaPlano, Norma, Operacion2d, Parte, PedidoBufer, PedidoCodec, PedidoImportar, Perfil, Que2d, Reanudacion, Reloj, Senal, Suceso,
    Tasa, TipoSenal, Ventilacion, Zona2d,
    operaciones,
};
use controlador::modulo::Diario;
use controlador::{Causa, Contexto, Fallo, Firmware};
use nv::interfaz::{CLON_REBANADA, Paquete};
use nv::tiempo::Instante;
use nv::{Error, Memoria};
use pantalla::edid::Edid;

use crate::arranque::{self, Equipo, Etapas};
use crate::arranque_general::{self, AVISO_PASO, Avance, DelVideo, General};
use crate::base::chips;
use crate::base::descubrimiento::contesta;
use crate::base::memoria::{BuferSistema, BuferVideo, Memorias};
use crate::dcn::v2_1::{Colores, Curva, SalidaActiva, audio};
use crate::enlace::{Pantalla, SinMotores, Vigilada, falta};
use crate::isp;
use crate::gfx::v9::aceleracion::{self, Anillos, Equipo as EquipoAcel, Filtro, Imagen, Rect};
use crate::gfx::v9::dibujo::{self, Dibujo, Estado};
use crate::gpu::Evento;
use crate::motor::conjunto::Conjunto;
use crate::motor::motores::Motores;
use crate::motor::tarjeta;
use crate::interfaz::{Bloque, Bufer, Falla, FormatoPixel, MemoriaVideo, Modo, Motor, R, RegistrosAbsolutos as _, Superficie, Valla};
use crate::smu::guardia::Guardia;
use crate::smu::video::CorrienteVideo;
use crate::vcn::carga::{self, Archivos, Cargado, Pieza};
use crate::vcn::codificacion::{CUANTIZADOR, CUANTIZADOR_AV1, Control};
use crate::vcn::codificador::{Origen, Pedido as PedidoCodificar};
use crate::vcn::generacion::{self, Generacion};
use crate::vcn::jpeg::{self, Como, Destino, Jpeg};
use crate::vcn::motor::{Modelo, Motor as MotorVideo};
use crate::vcn::tallas::Estandar;
use crate::vcn::vce;
use crate::vcn::video::{self, Destino as DestinoVideo, Pedido as PedidoVideo, Video};

/// Lado máximo de una superficie.
const LADO_MAXIMO: u32 = 16384;
/// El paso de una superficie es múltiplo de esto (lo pide el motor).
const PASO: u32 = 256;
/// Lado máximo del puntero de un motor de pantalla entero.
const LADO_CURSOR: u32 = 256;
/// Valores por color de la curva que mejor aprovecha el motor de pantalla.
const ENTRADAS_GAMA: u32 = 256;
/// Cuántos puntos se miran, por lado, para saber si una superficie tiene algo.
const MUESTRAS: u32 = 48;
/// Plazo de lo que espera el módulo por una operación propia.
const PLAZO_US: u64 = 2_000_000;
/// «NUVAROK» en la memoria de video antes de dormir.
const TESTIGO: u64 = 0x004b_4f52_4156_554e;
/// Lo que tarda en tomarse un cambio después del aviso del blanqueo.
const TOMA_US: u64 = 500;

enum Almacen {
    Video(Rc<BuferVideo>),
    Sistema(Rc<BuferSistema>),
}

impl Almacen {
    fn bufer(&self) -> Rc<dyn Bufer> {
        match self {
            Almacen::Video(b) => b.clone(),
            Almacen::Sistema(b) => b.clone(),
        }
    }
}

struct Reservado {
    superficie: Superficie,
    almacen: Almacen,
    /// Si es un cuadro de video, su forma: no se muestra ni se dibuja en él.
    nv12: Option<Nv12>,
}

/// Luz y, después de `paso` por el alto redondeado a 16, el color.
#[derive(Clone, Copy)]
struct Nv12 {
    ancho: u32,
    alto: u32,
    paso: u32,
    /// 10 bits en palabras de 16 (P010).
    diez: bool,
}

impl Nv12 {
    fn croma(&self) -> u32 {
        self.paso * self.alto.next_multiple_of(16)
    }
}

/// Lo que se puso en una pantalla, para volver a ponerlo si un cambio no entra.
#[derive(Clone, Default)]
struct Puesto {
    senal: Option<Encender>,
    imagen: Option<u32>,
    encima: BTreeMap<u8, EstadoPlano>,
    cursor: Option<FormaCursor>,
    gama: Option<Gama>,
    matriz: Option<[i64; 9]>,
    variable: bool,
}

/// Una parte de un cambio que ya se hizo.
#[derive(Clone, Copy)]
enum Hecho {
    Senal,
    Imagen,
    Encima(u8),
    Cursor,
    Gama,
    Matriz,
    Variable,
}

struct Radeon {
    e: Equipo,
    etapas: Etapas,
    diario: Diario,
    bufers: BTreeMap<u32, Reservado>,
    siguiente_bufer: u32,
    puestos: BTreeMap<u32, Puesto>,
    /// Salidas con el sonido encendido.
    audio: Vec<SalidaActiva>,
    /// Conectores de los que se quiere cada blanqueo, y los que tienen la
    /// interrupción puesta.
    vsync: BTreeSet<u32>,
    vsync_puesto: BTreeSet<u32>,
    /// Cambios que faltan por verse, con la marca de quien los pidió.
    avisos: Vec<(u32, u64)>,
    /// Se recuperó un motor y la aceleración todavía no se volvió a preparar.
    motor_recuperado: Cell<bool>,
    /// La última valla de aceleración entregada y hasta cuál pudo perderse.
    ultima_valla: u64,
    vallas_perdidas: u64,
    /// La tabla de la GART guardada al dormir.
    tabla_gart: Option<Vec<u8>>,
    /// Con el primer códec que se abre.
    jpeg: Option<Jpeg>,
    /// La última vez que se reinició la tarjeta entera.
    ultimo_reinicio: Option<Instante>,
    /// El video comprimido del motor VCN o UVD: se prepara con el primer códec.
    video: Option<Video>,
    video_fw: MicrocodigoVideo,
    /// Un cambio en lo que se anuncia del video, para contarlo en la próxima
    /// vuelta de `vigilar`.
    video_cambio: Option<String>,
    /// Lo que se le fijó al ventilador y la guardia que lo vigila.
    ventilador: Option<(Ventilacion, Guardia)>,
    del_video: DelVideo,
    numero_pci: u16,
    firmware: Firmware,
    /// El ISP4 de la cámara, en los chips que lo tienen.
    isp: isp::Isp,
    gpio: Option<Arc<dyn FuenteGpio>>,
}

// SEGURIDAD: lo que no es `Send` son los `Rc` y las celdas que comparten las
// partes del chip, y todos viven dentro de esta estructura: pasan juntos de un
// hilo a otro. El servicio llama al controlador desde un solo hilo a la vez, y
// los punteros son a memoria mapeada en el proceso entero.
unsafe impl Send for Radeon {}

/// Lo que no hay en una gráfica integrada ni sin procesador de energía propio.
fn sin_tarjeta(que: &str) -> Fallo {
    Fallo::nuevo(Causa::NoSoportado, format!("no soportado: {} en una gráfica integrada o sin procesador de energía conocido; lo gobierna su firmware", que))
}

/// El microcódigo del motor de video.
enum MicrocodigoVideo {
    /// El chip no lo lleva, o el paquete que lo trae todavía no se abrió.
    SinLeer,
    Leido(Archivos),
    /// En el PSP desde esa sesión; `None`: hay que entregarlo otra vez.
    Entregado(Option<u32>, Cargado),
    /// Falta o no cargó: sus normas no se anuncian.
    Fallido(Falla),
}

pub fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorVideo>, Fallo> {
    let Contexto { aparato, avisos, firmware, diario, recursos, .. } = contexto;
    let memoria_fisica = recursos.iter().find(|(n, _)| n == "memoria-fisica").map(|(_, r)| r);
    let mut etapas = Etapas::default();
    let aparato = aparato.pci()?;
    let numero = crate::base::aparato::identificador(&aparato)?;
    let arrancada = if chips::como_cezanne(numero) {
        let video = DelVideo { motor: Some(generacion::DE_CEZANNE), graficos: (9, 3, 0) };
        arranque::arrancar(&mut etapas, aparato, memoria_fisica, &firmware, &avisos).map(|e| (e, video))
    } else {
        arranque_general::arrancar(&mut etapas, aparato, memoria_fisica, &firmware, &avisos)
    };
    let Some((e, del_video)) = arrancada else {
        let mut texto = String::from("la gráfica no arrancó:\n");
        etapas.informe(&mut texto);
        return Err(hardware(texto));
    };
    let mut radeon = Box::new(Radeon {
        e,
        etapas,
        diario,
        bufers: BTreeMap::new(),
        siguiente_bufer: 1,
        puestos: BTreeMap::new(),
        audio: Vec::new(),
        vsync: BTreeSet::new(),
        vsync_puesto: BTreeSet::new(),
        avisos: Vec::new(),
        motor_recuperado: Cell::new(false),
        ultima_valla: 0,
        vallas_perdidas: 0,
        tabla_gart: None,
        jpeg: None,
        ultimo_reinicio: None,
        video: None,
        video_fw: MicrocodigoVideo::SinLeer,
        video_cambio: None,
        ventilador: None,
        del_video,
        numero_pci: numero,
        firmware,
        isp: isp::Isp::default(),
        gpio: None,
    });
    // Solo se lee: al PSP va con el primer códec que se abra.
    if let Some(Err(f)) = radeon.leer_video() {
        radeon.diario.anotar(format!("{}", f));
    }
    radeon.avisar_conectores(true);
    Ok(radeon)
}

/// `None`: el paquete que trae el archivo todavía no se abrió.
fn leer_ya(firmware: &Firmware, nombre: &str) -> Option<R<Vec<u8>>> {
    match firmware.leer_ya(nombre) {
        Ok(datos) => Some(Ok(datos)),
        Err(f) if f.causa == Causa::Sistema(Error::DebeEsperar) => None,
        Err(f) => Some(Err(Falla::nueva(format!("video: {f}")))),
    }
}

/// Cómo piden los colores del cable.
fn colores(e: &Encender) -> Colores {
    Colores { bits: e.bits, colorimetria: e.colorimetria, hdr: e.hdr, codificacion: e.codificacion }
}

fn hardware(texto: String) -> Fallo {
    Fallo::nuevo(Causa::Sistema(Error::Hardware), texto)
}

fn argumento(texto: String) -> Fallo {
    Fallo::nuevo(Causa::Argumento, texto)
}

fn estado(texto: String) -> Fallo {
    Fallo::nuevo(Causa::Sistema(Error::EstadoIncorrecto), texto)
}

fn memoria(f: Falla) -> Fallo {
    Fallo::nuevo(Causa::Sistema(Error::SinMemoria), f.texto)
}

fn rect(z: &Zona2d) -> Rect {
    Rect { x: z.x.min(i32::MAX as u32) as i32, y: z.y.min(i32::MAX as u32) as i32, ancho: z.ancho, alto: z.alto }
}

fn anillos(motores: &Option<Motores>) -> &dyn Anillos {
    match motores {
        Some(m) => m,
        None => &SinMotores,
    }
}

fn senal(s: &SalidaActiva) -> TipoSenal {
    match (s.dp, s.hdmi) {
        (true, _) => TipoSenal::DisplayPort,
        (_, true) => TipoSenal::Hdmi,
        _ => TipoSenal::Dvi,
    }
}

fn comprobaciones(parte: &str, lista: Vec<(String, R<String>)>) -> Vec<Comprobacion> {
    lista
        .into_iter()
        .map(|(nombre, r)| Comprobacion { parte: String::from(parte), nombre, resultado: r.map_err(Fallo::from) })
        .collect()
}

impl Radeon {
    fn pantalla(&self) -> Result<&Pantalla, Fallo> {
        self.e.pantalla.as_ref().ok_or_else(|| falta("la pantalla").into())
    }

    /// La pantalla solo tiene la señal que dejó el firmware.
    fn solo_firmware(&self) -> bool {
        self.e.pantalla.as_ref().is_some_and(Pantalla::solo_firmware)
    }

    fn lado_cursor(&self) -> Option<u32> {
        self.e.pantalla.as_ref().map_or(Some(LADO_CURSOR), Pantalla::lado_cursor)
    }

    /// Con la señal del firmware solo se cambia la superficie por otra igual y
    /// el puntero: lo demás se rechaza aquí, antes de tocar nada.
    fn revisar_del_firmware(&self, c: &CambioPantalla) -> Result<(), Fallo> {
        let sin = |que: &str| Err(Fallo::no_soportado(&format!("{} en esta generación", que)));
        match &c.senal {
            Some(Senal::Apagar) => return sin("apagar una pantalla"),
            Some(Senal::Encender(e)) => {
                let igual = |m: Modo| Modo { vic: 0, preferido: false, ..m };
                match self.pantalla()?.modo_unico(c.conector as usize) {
                    Some(m) if igual(m) == igual(e.modo) => {}
                    Some(_) => return sin("poner otro modo que el que dejó el firmware"),
                    None => return sin("encender un conector que el firmware dejó apagado"),
                }
            }
            None => {}
        }
        if let Some(Some(f)) = &c.cursor {
            let s = self.para_mostrar(f.bufer)?;
            match self.lado_cursor() {
                None => return sin("el puntero por hardware"),
                Some(l) if s.ancho > l || s.alto > l => return sin(&format!("un puntero de {}×{} (hasta {})", s.ancho, s.alto, l)),
                Some(_) => {}
            }
        }
        if c.gama.as_ref().is_some_and(Option::is_some) {
            return sin("la curva de color");
        }
        for p in &c.planos {
            let Some(estado) = &p.estado else { continue };
            if p.plano != ClasePlano::Primario {
                return sin("un plano superpuesto");
            }
            let nueva = self.para_mostrar(estado.bufer)?;
            if let Some(ahora) = self.pantalla()?.imagen_de(&self.salida(c.conector)?) {
                let diez = |s: &Superficie| s.formato == FormatoPixel::Xrgb2101010;
                if (nueva.ancho, nueva.alto, diez(&nueva)) != (ahora.ancho, ahora.alto, diez(&ahora)) {
                    return sin(&format!("una superficie distinta de {}×{} {:?}", ahora.ancho, ahora.alto, ahora.formato));
                }
            }
        }
        Ok(())
    }

    /// La salida encendida de un conector.
    fn salida(&self, conector: u32) -> Result<SalidaActiva, Fallo> {
        let salidas = self.pantalla()?.salidas();
        salidas
            .iter()
            .find(|s| s.conector == conector as usize)
            .copied()
            .ok_or_else(|| estado(format!("el conector {} no está encendido; están {:?}", conector, salidas)))
    }

    fn superficie(&self, bufer: u32) -> Result<&Reservado, Fallo> {
        self.bufers.get(&bufer).ok_or_else(|| argumento(format!("no existe el búfer {}", bufer)))
    }

    /// Los motores de Cezanne y sus parientes en marcha.
    fn de_cezanne(&self) -> bool {
        self.e.motores.as_ref().is_some_and(|m| m.renoir().is_some())
    }

    /// Si tiene un decodificador JPEG que se sabe manejar.
    fn hay_jpeg(&self) -> bool {
        self.jpeg_de().is_some()
    }

    /// Cómo se maneja el JPEG de este chip y quién le da energía, si el módulo
    /// puede usarlo: no lleva microcódigo, así que solo depende del PSP en
    /// VCN 1, donde va dentro del motor de video.
    fn jpeg_de(&self) -> Option<(jpeg::Forma, CorrienteVideo)> {
        let forma = jpeg::forma(self.del_video.motor?, self.e.regs.bases(Bloque::Vcn).get(1).copied())?;
        if matches!(forma, jpeg::Forma::DeVideo(_)) {
            return self.hay_video().map(|_| (forma, CorrienteVideo::Ninguna));
        }
        // Con `arranque` la energía la gobierna la SMU 12 de Cezanne, y el
        // motor pide la GART.
        let corriente = match &self.e.energia {
            _ if self.de_cezanne() => CorrienteVideo::JpegV12,
            Some(e) => e.jpeg(),
            None => CorrienteVideo::Ninguna,
        };
        let cabe = !self.de_cezanne() || self.e.memorias.hay_sistema();
        let hay = cabe && !matches!(corriente, CorrienteVideo::Ninguna) && self.e.regs.bases(Bloque::Vcn).len() > 1;
        hay.then_some((forma, corriente))
    }

    /// En VCN 1 el JPEG y el video no trabajan a la vez: antes de darle algo al
    /// video termina el cuadro de JPEG.
    fn turno_del_video(&mut self) -> Result<(), Fallo> {
        if let Some(j) = self.jpeg.as_mut().filter(|j| j.de_video()) {
            j.vaciar(&*self.e.regs, &self.e.memorias);
        }
        self.soltar_jpeg_colgado()
    }

    /// Y antes de un cuadro de JPEG, el video queda quieto y encendido.
    fn turno_del_jpeg(&mut self) -> Result<(), Fallo> {
        if !self.jpeg.as_ref().is_some_and(Jpeg::de_video) {
            return Ok(());
        }
        self.turno_del_video()?;
        self.preparar_video()?;
        let v = self.video.as_mut().ok_or_else(|| Fallo::no_soportado("el video comprimido en esta gráfica"))?;
        Ok(v.prestar(&*self.e.regs, &self.e.memorias)?)
    }

    /// Un JPEG colgado de VCN 1 se corta apagando el motor de video.
    fn soltar_jpeg_colgado(&mut self) -> Result<(), Fallo> {
        let Some(j) = self.jpeg.as_mut().filter(|j| j.pide_reinicio()) else { return Ok(()) };
        if let Some(v) = self.video.as_mut() {
            v.apagar(&*self.e.regs, "el JPEG se colgó")?;
        }
        j.reiniciado();
        Ok(())
    }

    /// Sin códecs de JPEG, el motor de video que lo alojaba se apaga si sobra.
    fn devolver_el_motor(&mut self) -> Result<(), Fallo> {
        if !self.jpeg.as_ref().is_some_and(|j| j.de_video() && j.sin_codecs()) {
            return Ok(());
        }
        self.soltar_jpeg_colgado()?;
        match self.video.as_mut() {
            Some(v) => Ok(v.devolver(&*self.e.regs)?),
            None => Ok(()),
        }
    }

    /// El motor de video del chip, si el módulo lo maneja: su microcódigo está
    /// y el PSP admite cargarlo. No dice que ya lo tenga.
    fn hay_video(&self) -> Option<Generacion> {
        self.e.motores.as_ref().and_then(Motores::sesion_psp)?;
        match self.video_fw {
            MicrocodigoVideo::Leido(_) | MicrocodigoVideo::Entregado(..) => Generacion::de(self.del_video.motor?),
            MicrocodigoVideo::SinLeer | MicrocodigoVideo::Fallido(_) => None,
        }
    }

    /// Lee los archivos del microcódigo, para saber qué anunciar; al PSP no se
    /// le entrega nada. `None`: nada que hacer ahora (el chip no lo lleva, ya se
    /// leyeron o el paquete que los trae todavía no se abrió).
    fn leer_video(&mut self) -> Option<R<()>> {
        if !matches!(self.video_fw, MicrocodigoVideo::SinLeer) {
            return None;
        }
        let version = self.del_video.motor?;
        Generacion::de(version)?;
        let nombre = generacion::firmware(version, self.e.chip.nombre, self.numero_pci);
        let archivo = leer_ya(&self.firmware, &nombre)?;
        let codificador = match generacion::firmware_codificador(version, self.e.chip.nombre) {
            Some(n) => Some(leer_ya(&self.firmware, n)?.map(|a| (n, a))),
            None => None,
        };
        let archivos = archivo.and_then(|archivo| -> R<Archivos> {
            carga::codigo(&nombre, &archivo)?;
            Ok(Archivos { nombre, archivo, codificador })
        });
        Some(match archivos {
            Ok(a) => {
                self.video_fw = MicrocodigoVideo::Leido(a);
                Ok(())
            }
            Err(f) => {
                self.video_fw = MicrocodigoVideo::Fallido(f.clone());
                Err(f)
            }
        })
    }

    /// Entrega al PSP el microcódigo del video si no lo tiene en esta sesión:
    /// con el primer códec que se abre. Si no carga, sus normas dejan de
    /// anunciarse; la pantalla y el JPEG propio no se tocan.
    fn entregar_video(&mut self) -> R<()> {
        let sesion = self.e.motores.as_ref().and_then(Motores::sesion_psp);
        if matches!(&self.video_fw, MicrocodigoVideo::Entregado(s, _) if sesion.is_some() && *s == sesion) {
            return Ok(());
        }
        let generacion = self.del_video.motor.and_then(Generacion::de);
        let generacion = generacion.ok_or_else(|| Falla::nueva("video: esta gráfica no tiene un motor de video que se maneje"))?;
        if let MicrocodigoVideo::Fallido(f) = &self.video_fw {
            return Err(f.clone());
        }
        if !carga::psp_disponible(self.e.motores.as_ref()) {
            return Err(Falla::nueva("video: el PSP no tiene su anillo abierto y no puede cargar el microcódigo del video"));
        }
        let archivos = match core::mem::replace(&mut self.video_fw, MicrocodigoVideo::SinLeer) {
            MicrocodigoVideo::Leido(a) => a,
            MicrocodigoVideo::Entregado(_, c) => c.archivos(),
            MicrocodigoVideo::SinLeer | MicrocodigoVideo::Fallido(_) => {
                return Err(Falla::nueva("video: el paquete con su microcódigo todavía no se abrió"));
            }
        };
        let pieza = if generacion == Generacion::Uvd7 { Pieza::Uvd } else { Pieza::Vcn };
        match Cargado::entregar(self.e.motores.as_ref(), &self.e.memorias, pieza, archivos) {
            Ok(c) => {
                let lugar = c.lugar;
                let codificador = c.codificador.as_ref().map(|r| r.as_ref().map(|&(_, _, l)| l).map_err(Clone::clone));
                if let Some(Err(f)) = &codificador {
                    self.video_cambio = Some(format!("FALLO al cargar el microcódigo del codificador de video: {f}"));
                }
                self.video_fw = MicrocodigoVideo::Entregado(sesion, c);
                match self.video.as_mut() {
                    Some(v) => v.recargar(&*self.e.regs, lugar, codificador),
                    None => Ok(()),
                }
            }
            Err(f) => {
                let apagado = self.video.as_mut().map_or(Ok(()), |v| v.apagar(&*self.e.regs, "se perdió su microcódigo"));
                self.video = None;
                self.video_fw = MicrocodigoVideo::Fallido(f.clone());
                self.video_cambio = Some(format!("FALLO al cargar el microcódigo del video; sus normas dejan de anunciarse: {f}"));
                apagado.and(Err(f))
            }
        }
    }

    /// Tras despertar o reiniciar la gráfica: si el PSP ya había recibido el
    /// microcódigo y su sesión es otra, se le vuelve a dar.
    fn recargar_video(&mut self) -> Option<R<()>> {
        let sesion = self.e.motores.as_ref().and_then(Motores::sesion_psp)?;
        let otra = matches!(&self.video_fw, MicrocodigoVideo::Entregado(s, _) if *s != Some(sesion));
        otra.then(|| self.entregar_video())
    }

    /// Lo que se cuenta al servicio cuando cambió lo que se anuncia del video.
    fn sucesos_del_video(&mut self) -> Option<Vec<Suceso>> {
        let mut avisos = Vec::new();
        let mut cambio = false;
        match self.leer_video() {
            Some(Ok(())) => cambio = true,
            Some(Err(f)) => avisos.push(format!("{}", f)),
            None => {}
        }
        match self.recargar_video() {
            Some(Ok(())) => cambio = true,
            Some(Err(f)) if self.video_cambio.is_none() => avisos.push(format!("{}", f)),
            _ => {}
        }
        if let Some(texto) = self.video_cambio.take() {
            avisos.push(texto);
            cambio = true;
        }
        if !cambio && avisos.is_empty() {
            return None;
        }
        let mut sucesos: Vec<Suceso> = avisos.into_iter().map(Suceso::Aviso).collect();
        if cambio {
            sucesos.push(Suceso::Recuperado { perdio_memoria: false });
        }
        Some(sucesos)
    }

    fn codecs(&self) -> Vec<CapacidadCodec> {
        let mut codecs = match (self.hay_video(), self.del_video.motor) {
            (Some(g), Some(v)) => video::capacidades(g, v),
            _ => Vec::new(),
        };
        // El H.264 de Vega lo codifica el VCE, con su propio microcódigo.
        let sin_vce = match &self.video_fw {
            MicrocodigoVideo::Leido(a) => matches!(a.codificador, Some(Err(_))),
            MicrocodigoVideo::Entregado(_, c) => matches!(c.codificador, Some(Err(_))),
            _ => false,
        };
        if sin_vce {
            codecs.retain(|n| !(n.codifica && n.norma == Norma::H264));
        }
        if self.hay_jpeg() {
            let lado = jpeg::LADO_MAXIMO;
            codecs.push(CapacidadCodec { norma: Norma::Jpeg, codifica: false, ancho_maximo: lado, alto_maximo: lado, bits: 8 });
        }
        codecs
    }

    /// Prepara el motor de video: su microcódigo, su memoria y su energía.
    fn preparar_video(&mut self) -> Result<(), Fallo> {
        self.entregar_video()?;
        if self.video.is_some() {
            return Ok(());
        }
        let sin = || Fallo::no_soportado("el video comprimido en esta gráfica");
        let generacion = self.hay_video().ok_or_else(sin)?;
        let version = self.del_video.motor.ok_or_else(sin)?;
        // Con `arranque` la energía la gobierna la SMU 12 de Cezanne.
        let corriente = match &self.e.energia {
            _ if self.de_cezanne() => CorrienteVideo::V12,
            Some(e) => e.video(),
            None => CorrienteVideo::Ninguna,
        };
        let MicrocodigoVideo::Entregado(_, c) = &self.video_fw else { return Err(sin()) };
        let modelo = Modelo {
            version,
            generacion,
            integrada: self.e.chip.integrada,
            graficos9: self.del_video.graficos.0 == 9,
            nombre: &c.nombre,
            archivo: &c.archivo,
        };
        let base = self.e.regs.bases(Bloque::Vcn).get(1).copied();
        let motor = MotorVideo::nuevo(base, &self.e.memorias, c.lugar, &modelo, corriente)?;
        let version_del_archivo = carga::version(&c.nombre, &c.archivo)?;
        // El codificador de Vega lleva su microcódigo; si falta, se decodifica
        // igual y codificar dice por qué no.
        let vce = c.codificador.as_ref().map(|r| -> R<vce::Motor> {
            let (nombre, archivo, lugar) = r.as_ref().map_err(Clone::clone)?;
            vce::Motor::nuevo(&self.e.memorias, *lugar, nombre, archivo, corriente)
        });
        self.video = Some(Video::nuevo(motor, generacion, version, version_del_archivo, vce));
        Ok(())
    }

    fn abrir_video(&mut self, cliente: u32, pedido: &PedidoCodec, norma: Estandar) -> Result<u32, Fallo> {
        let diez = pedido.formato == Formato::P010;
        if pedido.formato != Formato::Nv12 && !(diez && norma != Estandar::H264) {
            return Err(Fallo::no_soportado(&format!("decodificar {:?} a {:?}", pedido.norma, pedido.formato)));
        }
        self.preparar_video()?;
        self.turno_del_video()?;
        let tope = self
            .codecs()
            .into_iter()
            .find(|c| c.norma == pedido.norma)
            .ok_or_else(|| Fallo::no_soportado(&format!("decodificar {:?}", pedido.norma)))?;
        let (ancho, alto) = (pedido.ancho, pedido.alto);
        if ancho == 0 || alto == 0 || ancho > tope.ancho_maximo || alto > tope.alto_maximo {
            return Err(argumento(format!(
                "códec de {}×{}: hasta {}×{}",
                ancho, alto, tope.ancho_maximo, tope.alto_maximo
            )));
        }
        let pedido = PedidoVideo { norma, ancho, alto, diez, referencias: usize::from(pedido.referencias) };
        let v = self.video.as_mut().ok_or_else(|| Fallo::no_soportado("el video comprimido en esta gráfica"))?;
        Ok(v.abrir(&*self.e.regs, &self.e.memorias, cliente, pedido)?)
    }

    fn abrir_codificador(&mut self, cliente: u32, pedido: &PedidoCodec) -> Result<u32, Fallo> {
        let h265 = pedido.norma == Norma::H265;
        let av1 = pedido.norma == Norma::Av1;
        let diez = pedido.formato == Formato::P010;
        if pedido.formato != Formato::Nv12 && !(diez && (h265 || av1)) {
            return Err(Fallo::no_soportado(&format!("codificar {:?} desde {:?}", pedido.norma, pedido.formato)));
        }
        self.preparar_video()?;
        let bits = if diez { 10 } else { 8 };
        if !self.codecs().iter().any(|c| c.codifica && c.norma == pedido.norma && c.bits >= bits) {
            return Err(Fallo::no_soportado(&format!("codificar {:?} de {} bits", pedido.norma, bits)));
        }
        // El cuantizador de H.264 y H.265 va de 0 a 51; el de AV1, de 1 a 255.
        let control = match pedido.tasa {
            None if av1 => Control::Fijo(CUANTIZADOR_AV1),
            None => Control::Fijo(CUANTIZADOR),
            Some(Tasa::Fija { cuantizador }) if av1 => Control::Fijo(u32::from(cuantizador).max(1)),
            Some(Tasa::Fija { cuantizador }) => Control::Fijo(u32::from(cuantizador).min(51)),
            Some(Tasa::Constante { bits_por_segundo: 0 }) | Some(Tasa::Variable { bits_por_segundo: 0, .. }) => {
                return Err(argumento(String::from("codificar a 0 bits por segundo")));
            }
            Some(Tasa::Constante { bits_por_segundo }) => Control::Constante(bits_por_segundo),
            Some(Tasa::Variable { bits_por_segundo, maximo }) => Control::Variable { media: bits_por_segundo, maximo },
        };
        let pedido = PedidoCodificar { h265, av1, ancho: pedido.ancho, alto: pedido.alto, diez, control };
        self.turno_del_video()?;
        let v = self.video.as_mut().ok_or_else(|| Fallo::no_soportado("el video comprimido en esta gráfica"))?;
        Ok(v.abrir_codificador(&*self.e.regs, &self.e.memorias, cliente, pedido)?)
    }

    /// Un búfer que la pantalla puede leer.
    fn para_mostrar(&self, bufer: u32) -> Result<Superficie, Fallo> {
        let r = self.superficie(bufer)?;
        if r.nv12.is_some() {
            return Err(Fallo::no_soportado("mostrar un cuadro NV12 sin convertirlo"));
        }
        match r.almacen {
            Almacen::Video(_) => Ok(r.superficie),
            Almacen::Sistema(_) => {
                Err(argumento(format!("el búfer {} está en memoria del sistema: la pantalla no lo puede leer", bufer)))
            }
        }
    }

    // --- Cambios de pantalla --------------------------------------------------------------

    fn revisar_plano(&self, clase: ClasePlano, e: &EstadoPlano) -> Result<Superficie, Fallo> {
        let s = self.para_mostrar(e.bufer)?;
        if e.giro != Giro::Ninguno {
            return Err(Fallo::no_soportado("girar un plano"));
        }
        if clase == ClasePlano::Primario {
            if e.origen.is_some() || e.destino.is_some() || e.alfa != 255 {
                return Err(Fallo::no_soportado("recortar, mover o transparentar el plano principal"));
            }
        }
        if let Some(z) = e.origen {
            let cabe = |desde: u32, largo: u32, lado: u32| largo > 0 && desde.checked_add(largo).is_some_and(|f| f <= lado);
            if !cabe(z.x, z.ancho, s.ancho) || !cabe(z.y, z.alto, s.alto) {
                return Err(argumento(format!("el origen {:?} se sale de la superficie de {}×{}", z, s.ancho, s.alto)));
            }
        }
        Ok(s)
    }

    fn revisar_senal(&self, c: &CambioPantalla, e: &Encender) -> Result<(), Fallo> {
        if self.solo_firmware() && !matches!(e.codificacion, Codificacion::Automatica | Codificacion::Rgb) {
            return Err(Fallo::no_soportado("otra codificación que RGB en el cable en esta generación"));
        }
        let con_imagen = c.planos.iter().any(|p| p.plano == ClasePlano::Primario && p.estado.is_some());
        if !con_imagen && self.puestos.get(&c.conector).is_none_or(|p| p.imagen.is_none()) {
            return Err(argumento(String::from("encender una pantalla pide qué mostrar en el plano principal")));
        }
        Ok(())
    }

    fn revisar_cambio(&self, c: &CambioPantalla) -> Result<(), Fallo> {
        if self.solo_firmware() {
            self.revisar_del_firmware(c)?;
        }
        let enciende = match &c.senal {
            Some(Senal::Encender(e)) => {
                self.revisar_senal(c, e)?;
                true
            }
            Some(Senal::Apagar) => {
                self.salida(c.conector)?;
                if !c.planos.is_empty() || c.cursor.is_some() || c.gama.is_some() {
                    return Err(argumento(String::from("una pantalla que se apaga no cambia nada más")));
                }
                false
            }
            None => false,
        };
        if !enciende {
            self.salida(c.conector)?;
        }
        for p in &c.planos {
            match (&p.estado, p.plano) {
                (Some(_), ClasePlano::Superpuesto(n)) if u32::from(n) >= self.superpuestos() => {
                    return Err(Fallo::no_soportado(&format!("el plano superpuesto {}: esta gráfica tiene {}", n, self.superpuestos())));
                }
                (None, ClasePlano::Primario) => return Err(Fallo::no_soportado("quitar el plano principal sin apagar la pantalla")),
                (Some(e), clase) => {
                    self.revisar_plano(clase, e)?;
                }
                (None, _) => {}
            }
        }
        if let Some(Some(f)) = &c.cursor {
            self.para_mostrar(f.bufer)?;
        }
        if self.solo_firmware() && (c.matriz.as_ref().is_some_and(Option::is_some) || c.variable == Some(true)) {
            return Err(Fallo::no_soportado("la matriz de color o la frecuencia variable en esta generación"));
        }
        Ok(())
    }

    /// Un cambio que puede entrar en medio de un cuadro: solo otra imagen de la
    /// misma forma en el plano principal.
    fn revisar_inmediato(&self, c: &CambioPantalla) -> Result<(), Fallo> {
        let otra_cosa = c.senal.is_some() || c.cursor.is_some() || c.gama.is_some() || c.matriz.is_some() || c.variable.is_some();
        if self.solo_firmware() || otra_cosa || c.planos.iter().any(|p| p.plano != ClasePlano::Primario) {
            return Err(Fallo::no_soportado("cambiar en medio de un cuadro algo más que la imagen principal"));
        }
        let salida = self.salida(c.conector)?;
        for e in c.planos.iter().filter_map(|p| p.estado.as_ref()) {
            if !self.pantalla()?.misma_forma(&salida, &self.para_mostrar(e.bufer)?)? {
                return Err(Fallo::no_soportado("cambiar en medio de un cuadro a una superficie de otra forma"));
            }
        }
        Ok(())
    }

    /// Los planos superpuestos de una pantalla: uno por tubería, menos la del
    /// fondo. Con varias pantallas se los reparten.
    fn superpuestos(&self) -> u32 {
        if self.solo_firmware() {
            return 0;
        }
        self.e.pantalla.as_ref().map_or(0, |p| p.planos_maximos(&*self.e.regs) as u32)
    }

    /// Alcanzan las tuberías: una por pantalla encendida y una por plano.
    fn alcanzan_tuberias(&self, cambios: &[CambioPantalla]) -> Result<(), Fallo> {
        if self.solo_firmware() {
            return Ok(());
        }
        let p = self.pantalla()?;
        let mut usos: BTreeMap<u32, BTreeSet<u8>> = p.salidas().iter().map(|s| (s.conector as u32, BTreeSet::new())).collect();
        for (n, puesto) in &self.puestos {
            if let Some(u) = usos.get_mut(n) {
                u.extend(puesto.encima.keys());
            }
        }
        for c in cambios {
            match &c.senal {
                Some(Senal::Encender(_)) => {
                    usos.insert(c.conector, BTreeSet::new());
                }
                Some(Senal::Apagar) => {
                    usos.remove(&c.conector);
                }
                None => {}
            }
            let Some(u) = usos.get_mut(&c.conector) else { continue };
            for plano in &c.planos {
                if let ClasePlano::Superpuesto(n) = plano.plano {
                    if plano.estado.is_some() { u.insert(n) } else { u.remove(&n) };
                }
            }
        }
        let (piden, hay) = (usos.values().map(|u| 1 + u.len()).sum::<usize>(), p.salidas_maximas(&*self.e.regs));
        if piden > hay {
            return Err(Fallo::no_soportado(&format!("{} pantallas y planos a la vez: la gráfica tiene {} tuberías", piden, hay)));
        }
        Ok(())
    }

    /// Se apagaron salidas por dentro (los monitores de un concentrador que se
    /// fue): lo que se sabía de ellas ya no vale.
    fn olvidar_apagadas(&mut self) {
        let vivas: BTreeSet<u32> = self.e.pantalla.iter().flat_map(|p| p.salidas()).map(|s| s.conector as u32).collect();
        self.puestos.retain(|c, _| vivas.contains(c));
        self.vsync.retain(|c| vivas.contains(c));
        self.vsync_puesto.retain(|c| vivas.contains(c));
        self.avisos.retain(|a| vivas.contains(&a.0));
        self.audio.retain(|s| vivas.contains(&(s.conector as u32)));
    }

    /// Pide o deja de pedir la interrupción de lo que se enchufa.
    fn avisar_conectores(&self, si: bool) {
        if let Some(p) = self.e.pantalla.as_ref().filter(|_| self.e.motores.is_some() && self.e.interrupcion.is_some()) {
            p.avisar_conectores(&*self.e.regs, si);
        }
    }

    /// Hay interrupción de blanqueo.
    fn con_vsync(&self) -> bool {
        self.e.motores.is_some() && self.e.interrupcion.is_some() && !self.solo_firmware()
    }

    /// Vuelve a pedir los avisos de la pantalla que alguien espera.
    fn reponer_avisos(&mut self) -> Vec<String> {
        let mut fallos = Vec::new();
        for conector in self.vsync.clone() {
            if self.con_vsync() && self.salida(conector).is_ok() {
                fallos.extend(self.ajustar_vsync(conector).err().map(|f| format!("el aviso de blanqueo: {}", f)));
            }
        }
        self.avisar_conectores(true);
        fallos
    }

    /// Pone o quita la interrupción de blanqueo de un conector según quién la espere.
    fn ajustar_vsync(&mut self, conector: u32) -> Result<(), Fallo> {
        let quieren = self.vsync.contains(&conector) || self.avisos.iter().any(|a| a.0 == conector);
        if quieren == self.vsync_puesto.contains(&conector) {
            return Ok(());
        }
        let salida = self.salida(conector)?;
        self.pantalla()?.avisar_vsync(&*self.e.regs, &salida, quieren)?;
        if quieren { self.vsync_puesto.insert(conector) } else { self.vsync_puesto.remove(&conector) };
        Ok(())
    }

    /// Los cambios con aviso que ya se ven, de los conectores que diga `cuales`.
    fn entraron(&mut self, cuales: impl Fn(u32) -> bool, instante: i64) -> Vec<Suceso> {
        let mut faltan = Vec::new();
        let mut sucesos = Vec::new();
        for (conector, marca) in core::mem::take(&mut self.avisos) {
            let pendiente = || {
                let salida = self.salida(conector).ok()?;
                self.pantalla().ok()?.cambio_pendiente(&*self.e.regs, &salida).ok()
            };
            // El blanqueo se avisa un poco antes de que el cambio se tome.
            let desde = Instante::ahora().como_ns();
            let mut falta = !cuales(conector) || pendiente() == Some(true);
            while falta && cuales(conector) && Instante::ahora().como_ns().saturating_sub(desde) < TOMA_US as i64 * 1000 {
                self.e.regs.pausa_us(20);
                falta = pendiente() == Some(true);
            }
            if falta {
                faltan.push((conector, marca));
            } else {
                sucesos.push(Suceso::Entro { conector, marca, instante });
            }
        }
        self.avisos = faltan;
        sucesos
    }

    fn poner_senal(&mut self, conector: u32, e: &Encender, imagen: u32) -> Result<(), Fallo> {
        let superficie = self.para_mostrar(imagen)?;
        let monitor = e.monitor.as_ref().and_then(|b| Edid::leer(b).ok());
        let (Some(p), Some(atom)) = (self.e.pantalla.as_mut(), self.e.atom.as_mut()) else {
            return Err(falta("la pantalla").into());
        };
        p.fijar_modo(&*self.e.regs, atom, conector as usize, &e.modo, &superficie, monitor.as_ref(), &colores(e))?;
        Ok(())
    }

    fn poner_imagen(&mut self, conector: u32, bufer: u32, en_vsync: bool, esperar: bool) -> Result<(), Fallo> {
        let (salida, superficie) = (self.salida(conector)?, self.para_mostrar(bufer)?);
        let p = self.e.pantalla.as_mut().ok_or_else(|| falta("la pantalla"))?;
        Ok(p.cambiar_superficie(&*self.e.regs, &salida, &superficie, en_vsync, esperar)?)
    }

    fn poner_encima(&mut self, conector: u32, nivel: u8, estado: Option<&EstadoPlano>) -> Result<(), Fallo> {
        let salida = self.salida(conector)?;
        let superficie = match estado {
            Some(e) => {
                let mut s = self.para_mostrar(e.bufer)?;
                if e.mezcla == MezclaPlano::Ignorar && s.formato == FormatoPixel::Argb8888 {
                    s.formato = FormatoPixel::Xrgb8888;
                }
                Some((s, e))
            }
            None => None,
        };
        let p = self.e.pantalla.as_mut().ok_or_else(|| falta("la pantalla"))?;
        let modo = p.modo_de(&salida)?;
        let plano = superficie.as_ref().map(|(s, e)| {
            let origen = e.origen.unwrap_or(Zona2d { x: 0, y: 0, ancho: s.ancho, alto: s.alto });
            let destino = e.destino.unwrap_or(EnPantalla { x: 0, y: 0, ancho: modo.ancho, alto: modo.alto });
            (s, origen, destino, e.alfa, e.mezcla == MezclaPlano::Recta)
        });
        Ok(p.plano(&*self.e.regs, &salida, nivel, plano)?)
    }

    fn poner_cursor(&mut self, conector: u32, forma: Option<&FormaCursor>) -> Result<(), Fallo> {
        let salida = self.salida(conector)?;
        let forma = match forma {
            Some(f) => Some((self.para_mostrar(f.bufer)?, f)),
            None => None,
        };
        let p = self.e.pantalla.as_mut().ok_or_else(|| falta("la pantalla"))?;
        Ok(p.cursor(&*self.e.regs, &salida, forma.as_ref().map(|(s, f)| (s, *f)))?)
    }

    fn poner_gama(&mut self, conector: u32, gama: Option<&Gama>) -> Result<(), Fallo> {
        let salida = self.salida(conector)?;
        let curva = gama.map(|g| Curva { rojo: g.rojo.clone(), verde: g.verde.clone(), azul: g.azul.clone() });
        let p = self.e.pantalla.as_mut().ok_or_else(|| falta("la pantalla"))?;
        Ok(p.gama(&*self.e.regs, &salida, curva.as_ref())?)
    }

    fn poner_matriz(&mut self, conector: u32, matriz: Option<&[i64; 9]>) -> Result<(), Fallo> {
        let salida = self.salida(conector)?;
        let p = self.e.pantalla.as_mut().ok_or_else(|| falta("la pantalla"))?;
        Ok(p.matriz(&*self.e.regs, &salida, matriz)?)
    }

    fn poner_variable(&mut self, conector: u32, si: bool) -> Result<(), Fallo> {
        let salida = self.salida(conector)?;
        let p = self.e.pantalla.as_mut().ok_or_else(|| falta("la pantalla"))?;
        Ok(p.variable(&*self.e.regs, &salida, si)?)
    }

    fn apagar_salida(&mut self, conector: u32) -> Result<(), Fallo> {
        let salida = self.salida(conector)?;
        let (Some(p), Some(atom)) = (self.e.pantalla.as_mut(), self.e.atom.as_mut()) else {
            return Err(falta("la pantalla").into());
        };
        Ok(p.apagar(&*self.e.regs, atom, &salida)?)
    }

    /// Hace un cambio parte por parte y anota en `hechos` las que entraron.
    fn hacer(&mut self, c: &CambioPantalla, (en_vsync, esperar): (bool, bool), hechos: &mut Vec<(u32, Hecho)>) -> Result<(), Fallo> {
        let n = c.conector;
        let pedida = c.planos.iter().rev().find(|p| p.plano == ClasePlano::Primario).and_then(|p| p.estado).map(|e| e.bufer);
        match &c.senal {
            Some(Senal::Encender(e)) => {
                let imagen = pedida
                    .or_else(|| self.puestos.get(&n).and_then(|p| p.imagen))
                    .ok_or_else(|| argumento(String::from("no hay qué mostrar en el plano principal")))?;
                self.poner_senal(n, e, imagen)?;
                hechos.push((n, Hecho::Senal));
                let puesto = self.puestos.entry(n).or_default();
                // Se vuelve a leer el monitor si hay que repetirlo: puede ser otro.
                puesto.senal = Some(Encender { monitor: None, ..(**e).clone() });
                puesto.imagen = Some(imagen);
                // Con otro modo los planos ya no están donde se pusieron.
                let sobran = core::mem::take(&mut puesto.encima);
                let variable = core::mem::take(&mut puesto.variable);
                for nivel in sobran.into_keys() {
                    self.poner_encima(n, nivel, None)?;
                }
                // La frecuencia variable sigue si el modo nuevo la admite.
                if variable && c.variable.is_none() && self.poner_variable(n, true).is_ok() {
                    self.puestos.entry(n).or_default().variable = true;
                }
                // Puede haber cambiado de salida.
                self.vsync_puesto.remove(&n);
                self.ajustar_vsync(n)?;
            }
            Some(Senal::Apagar) => {
                self.apagar_salida(n)?;
                self.puestos.remove(&n);
                self.vsync.remove(&n);
                self.vsync_puesto.remove(&n);
                hechos.push((n, Hecho::Senal));
            }
            None => {
                if let Some(bufer) = pedida {
                    self.poner_imagen(n, bufer, en_vsync, esperar)?;
                    self.puestos.entry(n).or_default().imagen = Some(bufer);
                    hechos.push((n, Hecho::Imagen));
                }
            }
        }
        for p in &c.planos {
            let ClasePlano::Superpuesto(nivel) = p.plano else { continue };
            self.poner_encima(n, nivel, p.estado.as_ref())?;
            let encima = &mut self.puestos.entry(n).or_default().encima;
            match p.estado {
                Some(e) => encima.insert(nivel, e),
                None => encima.remove(&nivel),
            };
            hechos.push((n, Hecho::Encima(nivel)));
        }
        if let Some(forma) = &c.cursor {
            self.poner_cursor(n, forma.as_ref())?;
            self.puestos.entry(n).or_default().cursor = *forma;
            hechos.push((n, Hecho::Cursor));
        }
        if let Some(gama) = &c.gama {
            self.poner_gama(n, gama.as_ref())?;
            self.puestos.entry(n).or_default().gama = gama.clone();
            hechos.push((n, Hecho::Gama));
        }
        if let Some(matriz) = &c.matriz {
            self.poner_matriz(n, matriz.as_ref())?;
            self.puestos.entry(n).or_default().matriz = *matriz;
            hechos.push((n, Hecho::Matriz));
        }
        if let Some(si) = c.variable {
            self.poner_variable(n, si)?;
            self.puestos.entry(n).or_default().variable = si;
            hechos.push((n, Hecho::Variable));
        }
        Ok(())
    }

    /// Repone una parte como estaba antes de un cambio que no entró entero.
    fn deshacer(&mut self, conector: u32, hecho: Hecho, antes: &Puesto) -> Result<(), Fallo> {
        match hecho {
            Hecho::Senal => match (&antes.senal, antes.imagen) {
                (Some(e), Some(imagen)) => {
                    self.poner_senal(conector, e, imagen)?;
                    for (nivel, estado) in &antes.encima {
                        self.poner_encima(conector, *nivel, Some(estado))?;
                    }
                    if antes.variable { self.poner_variable(conector, true) } else { Ok(()) }
                }
                // Antes estaba lo del firmware.
                _ => self.restaurar().into_iter().next().map_or(Ok(()), Err),
            },
            Hecho::Imagen => match antes.imagen {
                Some(b) => self.poner_imagen(conector, b, false, false),
                None => self.restaurar().into_iter().next().map_or(Ok(()), Err),
            },
            Hecho::Encima(nivel) => self.poner_encima(conector, nivel, antes.encima.get(&nivel)),
            Hecho::Cursor => self.poner_cursor(conector, antes.cursor.as_ref()),
            Hecho::Gama => self.poner_gama(conector, antes.gama.as_ref()),
            Hecho::Matriz => self.poner_matriz(conector, antes.matriz.as_ref()),
            Hecho::Variable => self.poner_variable(conector, antes.variable),
        }
    }

    /// Llegó una interrupción de pantalla: blanqueos, cambios que ya entraron,
    /// algo que se enchufó o se quitó, o un monitor que llama.
    fn atender_pantalla(&mut self, sucesos: &mut Vec<Suceso>) {
        let Some(p) = self.e.pantalla.as_ref() else { return };
        let llegaron: Vec<u32> = p.atender_vsync(&*self.e.regs).iter().map(|s| s.conector as u32).collect();
        let instante = Instante::ahora().como_ns();
        let (cambio, llaman) = p.atender_conectores(&*self.e.regs);
        if cambio || llegaron.is_empty() && llaman.is_empty() {
            sucesos.push(Suceso::Conectores);
        }
        for &conector in &llegaron {
            if self.vsync.contains(&conector) {
                sucesos.push(Suceso::Vsync { conector, instante });
            } else if !self.avisos.iter().any(|a| a.0 == conector) {
                // Ya nadie lo espera.
                if let Err(f) = self.ajustar_vsync(conector) {
                    self.diario.anotar(format!("no se pudo quitar el aviso de blanqueo: {}", f));
                }
            }
        }
        sucesos.extend(self.entraron(|c| llegaron.contains(&c), instante));
        for conector in llaman {
            let (Some(p), Some(atom)) = (self.e.pantalla.as_mut(), self.e.atom.as_mut()) else { return };
            match p.atender_llamada(&*self.e.regs, atom, conector) {
                Ok(None) => {}
                Ok(Some(hecho)) => {
                    self.olvidar_apagadas();
                    sucesos.push(Suceso::Aviso(format!("aviso de la pantalla {}: {}", conector, hecho)));
                    sucesos.push(Suceso::Conectores);
                }
                Err(f) => sucesos.push(Suceso::Aviso(format!("FALLO al atender al monitor del conector {}: {}", conector, f))),
            }
        }
    }

    // --- Motores --------------------------------------------------------------------------

    /// El ventilador otra vez automático, y sin guardia.
    fn soltar_ventilador(&mut self) -> Option<Falla> {
        let hecho = self.e.energia.as_mut().and_then(|en| en.restaurar(&*self.e.regs).err());
        // Si no se pudo, la guardia lo intenta al soltarse.
        if let Some((_, guardia)) = self.ventilador.take()
            && hecho.is_none()
        {
            guardia.olvidar();
        }
        hecho
    }

    /// Cada vuelta: sigue la curva y da el latido a la guardia.
    fn atender_ventilador(&mut self) -> Option<String> {
        let regs = self.e.regs.clone();
        let energia = self.e.energia.as_mut()?;
        let mut aviso = None;
        if let Some((como, guardia)) = &self.ventilador
            && guardia.atender()
            && let Ok(tarjeta) = energia.tarjeta()
        {
            aviso = Some(match tarjeta.restaurar(&*regs).and_then(|()| tarjeta.fijar_ventilador(&*regs, como.clone())) {
                Ok(()) => String::from("el ventilador quedó sin atender y volvió un momento a automático; ya está otra vez como se fijó"),
                Err(f) => format!("el ventilador quedó sin atender y no se pudo volver a fijar: {}", f),
            });
        }
        if let Some(f) = energia.atender(&*regs).err() {
            aviso = Some(format!("{}", f));
        }
        // La tarjeta lo soltó (se calentó de más o falló): ya no hay qué vigilar.
        if energia.tarjeta().is_ok_and(|t| !t.tomado())
            && let Some((_, guardia)) = self.ventilador.take()
        {
            guardia.olvidar();
        }
        aviso
    }

    /// Tras recuperar un motor, lo que la aceleración tenía en él se perdió y
    /// ella se prepara otra vez.
    fn tras_recuperar(&mut self) {
        if !self.motor_recuperado.replace(false) {
            return;
        }
        let Some(acel) = self.e.aceleracion.as_mut() else { return };
        let equipo = EquipoAcel { anillos: anillos(&self.e.motores), memoria: &self.e.memorias };
        let perdido = acel.esperar_todo(&equipo).err();
        let rearmada = acel.reanudar(&self.e.memorias).err();
        if let Some(f) = perdido {
            self.vallas_perdidas = self.ultima_valla;
            self.diario.avisar(format!("aviso de la gráfica: se perdieron operaciones de aceleración: {}", f));
        }
        if let Some(f) = rearmada {
            self.diario.avisar(format!("FALLO al preparar otra vez la aceleración: {}", f));
        }
    }

    /// Hace algo con `dibujo` y la gráfica; si por el camino se recuperó un
    /// motor, la aceleración se prepara otra vez.
    fn con_dibujo<T>(&mut self, hacer: impl FnOnce(&mut Dibujo, &Vigilada, &Memorias) -> R<T>) -> Result<T, Fallo> {
        let (Some(d), Some(m)) = (self.e.dibujo.as_mut(), self.e.motores.as_ref()) else {
            return Err(falta("el dibujo").into());
        };
        let r = hacer(d, &Vigilada { gpu: m, recuperado: &self.motor_recuperado }, &self.e.memorias);
        self.tras_recuperar();
        Ok(r?)
    }

    /// Hace una parte del arranque de los motores y pide la que sigue. Con ellos
    /// en marcha cambian las capacidades, y eso se dice con `Recuperado`.
    fn seguir_arranque(&mut self) -> Vec<Suceso> {
        loop {
            let hecho = match arranque_general::avanzar(&mut self.e, &mut self.etapas) {
                Avance::Nada => return Vec::new(),
                Avance::Sigue => match self.e.general.as_ref().map(General::pedir_paso) {
                    Some(Ok(())) => return Vec::new(),
                    // Sin el aviso nadie volvería a llamar: se sigue aquí.
                    _ => continue,
                },
                Avance::Termino(hecho) => hecho,
            };
            // La aceleración es otra: sus vallas empiezan de nuevo.
            self.ultima_valla = 0;
            let texto = match hecho {
                Ok(()) => String::from("los motores de la gráfica ya están en marcha"),
                Err(f) => format!("FALLO al encender los motores de la gráfica: {}", f),
            };
            // Antes de `Recuperado`: con él se vuelven a leer las capacidades.
            let video = self.recargar_video().and_then(Result::err).map(|f| Suceso::Aviso(format!("{}", f)));
            let mut sucesos: Vec<Suceso> = video.into_iter().collect();
            sucesos.push(Suceso::Aviso(texto));
            // Con los motores ya llegan los avisos de la pantalla. Lo enchufado
            // pudo cambiar mientras nadie los recogía.
            sucesos.extend(self.reponer_avisos().into_iter().map(|f| Suceso::Aviso(format!("FALLO en {}", f))));
            sucesos.extend([Suceso::Recuperado { perdio_memoria: false }, Suceso::Conectores]);
            return sucesos;
        }
    }

    /// Las referencias y la memoria del motor de video se perdieron: sus códecs
    /// dejan de existir y el que los usa los abre de nuevo. Los motores se crean
    /// otra vez y su PSP cuenta desde el principio.
    fn olvidar_video(&mut self) {
        self.isp.olvidar();
        self.video = None;
        if let MicrocodigoVideo::Entregado(sesion, _) = &mut self.video_fw {
            *sesion = None;
        }
    }

    /// Detiene el ISP de la cámara y le quita la corriente, antes que a los
    /// motores. En un chip sin ISP no toca nada.
    fn apagar_isp(&mut self) -> Option<Fallo> {
        let mut fallo = None;
        self.con_puerta_isp(&mut |puerta| fallo = puerta.apagar().err());
        fallo
    }

    /// Si la memoria de video conserva lo de antes de dormir.
    fn video_conservado(&self) -> bool {
        let Some(t) = &self.e.testigo else { return true };
        self.e.memorias.vaciar_hdp();
        // SEGURIDAD: la página del testigo es solo de este módulo.
        unsafe { t.puntero().cast::<u64>().read_volatile() == TESTIGO }
    }

    fn reanudar_motores(&mut self) -> Vec<String> {
        let mut fallos = Vec::new();
        if let Some(m) = &self.e.motores {
            if let Err(f) = m.reanudar() {
                fallos.push(format!("el motor gráfico: {}", f));
            }
        }
        if let Some(d) = self.e.dibujo.as_mut() {
            d.motores_repuestos();
        }
        fallos
    }

    /// Sin la memoria de video: la tabla de la GART se repone, la pantalla se
    /// vuelve a leer y el motor y el dibujo se crean otra vez. Los espacios de
    /// los clientes se pierden.
    fn rehacer_grafica(&mut self) -> Vec<String> {
        let mut fallos = Vec::new();
        let e = &mut self.e;
        // Antes de armar lo nuevo se suelta lo viejo: al soltarse, el motor
        // viejo apaga los anillos de interrupciones.
        e.dibujo = None;
        // Una tarjeta que se quedó sin corriente no tiene ni su memoria de
        // video hasta que el BIOS la inicia.
        let apagada = e.atom.as_mut().filter(|a| e.general.is_some() && !e.chip.integrada && tarjeta::sin_encender(&*e.regs, a));
        if let Some(atom) = apagada {
            match tarjeta::encender(&*e.regs, atom) {
                Ok(t) => self.diario.anotar(format!("la gráfica volvió sin iniciar: {}", t)),
                Err(f) => {
                    fallos.push(format!("la tarjeta: {}", f));
                    e.motores = None;
                    return fallos;
                }
            }
        }
        if let Some(copia) = &self.tabla_gart {
            if let Err(f) = e.memorias.reponer_gart(copia) {
                fallos.push(format!("la GART: {}", f));
            }
        }
        let habia_motor = e.motores.take().is_some();
        if let Some(atom) = e.atom.as_mut() {
            let retomada = match e.pantalla.as_mut() {
                // Sin saber poner un modo, la imagen vuelve solo si la dejó el firmware.
                Some(p) if p.solo_firmware() => {
                    Pantalla::tomar_del_firmware(&*e.regs, atom).map(|n| *p = n)
                }
                Some(p) => p.despertar(&*e.regs, atom),
                None => Ok(()),
            };
            if let Err(f) = retomada {
                fallos.push(format!("la pantalla: {}", f));
            }
        }
        let Some(gart) = e.memorias.gart().filter(|_| habia_motor) else { return fallos };
        let hechos = match &e.general {
            Some(g) => g.motores(&e.regs, gart, &e.memorias, &e.microcodigo),
            None => arranque::motor_grafico(&e.regs, gart, &e.memorias, &e.microcodigo).map(|m| Motores::Renoir(Box::new(m))),
        };
        match hechos {
            Ok(m) => {
                for (nombre, r) in m.etapas() {
                    if let Err(f) = r {
                        fallos.push(format!("el motor gráfico, {}: {}", nombre, f));
                    }
                }
                if m.arquitectura().is_some() {
                    match Dibujo::nuevo(&m, &e.memorias) {
                        Ok(d) => e.dibujo = Some(d),
                        Err(f) => fallos.push(format!("el dibujo: {}", f)),
                    }
                }
                e.motores = Some(m);
            }
            Err(f) => fallos.push(format!("el motor gráfico: {}", f)),
        }
        fallos
    }

    /// Reinicia la tarjeta entera. Los motores arrancan después, por partes; los
    /// espacios de los clientes y sus imágenes en la memoria de video se pierden.
    fn reiniciar_tarjeta(&mut self) -> Result<Vec<Suceso>, Fallo> {
        if self.solo_firmware() {
            return Err(Fallo::no_soportado("reiniciar una gráfica cuya imagen solo la sabe encender el firmware"));
        }
        if let (Some(g), Some(atom)) = (&self.e.general, &self.e.atom) {
            g.se_reinicia(&*self.e.regs, atom)?;
        }
        self.ultimo_reinicio = Some(Instante::ahora());
        let mut sucesos = Vec::new();
        if let Some(f) = self.apagar_isp() {
            sucesos.push(Suceso::Aviso(format!("al reiniciar la gráfica, el ISP de la cámara no se apagó: {}", f)));
        }
        let mut avisar = |que: &str, f: Falla| sucesos.push(Suceso::Aviso(format!("al reiniciar la gráfica, {}: {}", que, f)));
        if let Some(f) = self.soltar_ventilador() {
            avisar("el ventilador no se soltó", f);
        }
        if let Some(f) = self.jpeg.as_mut().and_then(|j| j.apagar(&*self.e.regs, "la tarjeta se reinicia").err()) {
            avisar("el JPEG no se apagó", f);
        }
        if let Some(f) = self.video.as_mut().and_then(|v| v.apagar(&*self.e.regs, "la tarjeta se reinicia").err()) {
            avisar("el video no se apagó", f);
        }
        self.olvidar_video();
        let e = &mut self.e;
        if let Some(f) = e.motores.as_ref().and_then(|m| m.suspender().err()) {
            avisar("los motores no se detuvieron", f);
        }
        let copia = e.memorias.copiar_gart();
        let hecho = arranque_general::reiniciar_tarjeta(e, copia.as_deref())?;
        self.ultima_valla = 0;
        self.vallas_perdidas = 0;
        self.motor_recuperado.set(false);
        self.audio.clear();
        self.vsync_puesto.clear();
        if let (Some(_), Some(atom)) = (&e.pantalla, e.atom.as_mut()) {
            match Pantalla::tomar_general(&*e.regs, atom) {
                Ok((p, motivo)) => {
                    e.pantalla = Some(p);
                    if let Some(f) = motivo {
                        avisar("la pantalla no volvió entera", f);
                    }
                }
                Err(f) => avisar("la pantalla no volvió", f),
            }
        }
        // Lo que esperaba un cuadro ya no lo va a ver.
        let quedaron = self.entraron(|_| true, Instante::ahora().como_ns());
        sucesos.extend(quedaron);
        self.olvidar_apagadas();
        sucesos.push(Suceso::Aviso(format!("la gráfica quedó {}", hecho)));
        sucesos.push(Suceso::Recuperado { perdio_memoria: true });
        Ok(sucesos)
    }

    /// Un motor que no vuelve de otra manera pide reiniciar la tarjeta, si con
    /// eso no se pierde la imagen para siempre y no se acaba de hacer.
    fn ultimo_recurso(&mut self) -> Vec<Suceso> {
        /// Si vuelve a fallar antes de esto, el motor se queda retirado: lo suyo
        /// lo hace el procesador.
        const ENTRE_REINICIOS_NS: i64 = 600_000_000_000;
        let Some(motor) = self.e.motores.as_ref().and_then(Motores::general).and_then(Conjunto::perdido) else {
            return Vec::new();
        };
        let ahora = Instante::ahora().como_ns();
        let reciente = self.ultimo_reinicio.is_some_and(|t| ahora.saturating_sub(t.como_ns()) < ENTRE_REINICIOS_NS);
        if reciente || self.solo_firmware() {
            return Vec::new();
        }
        let mut sucesos = alloc::vec![Suceso::Aviso(format!("{:?} no volvió: se reinicia la tarjeta entera", motor))];
        match self.reiniciar_tarjeta() {
            Ok(s) => sucesos.extend(s),
            Err(f) => sucesos.push(Suceso::Aviso(format!("FALLO al reiniciar la tarjeta: {}", f))),
        }
        sucesos
    }

    fn probar_pantalla(&mut self) -> Vec<Comprobacion> {
        let e = &mut self.e;
        let lista = match (e.pantalla.as_mut(), e.atom.as_mut()) {
            (Some(p), Some(atom)) => p.probar(&*e.regs, atom, &e.memorias),
            _ => return comprobaciones("pantalla", alloc::vec![(String::from("disponibilidad"), Err(falta("la pantalla")))]),
        };
        // Quedó lo del firmware, sin planos ni puntero.
        self.puestos.clear();
        comprobaciones("pantalla", lista)
    }
}

impl Drop for Radeon {
    /// El motor se detiene y la gráfica deja de leer la memoria del sistema
    /// antes de que esa memoria se devuelva. La imagen sigue: sale de la de video.
    fn drop(&mut self) {
        if let Some(f) = self.soltar_ventilador() {
            nv::eprintln!("video: el ventilador: {}", f);
        }
        let isp = self.apagar_isp();
        if let Some(f) = &isp {
            nv::eprintln!("video: el ISP de la cámara: {}", f);
        }
        self.isp.soltar(self.e.memorias.gart().as_deref(), isp.is_some());
        self.avisar_conectores(false);
        for s in core::mem::take(&mut self.audio) {
            audio::apagar(&*self.e.regs, &s);
        }
        // Su memoria se devuelve al final, ya sin bus.
        let mut jpeg = self.jpeg.take();
        if let Some(f) = jpeg.as_mut().and_then(|j| j.apagar(&*self.e.regs, "se cerró la gráfica").err()) {
            nv::eprintln!("video: {}", f);
        }
        let mut video = self.video.take();
        if let Some(f) = video.as_mut().and_then(|v| v.apagar(&*self.e.regs, "se cerró la gráfica").err()) {
            nv::eprintln!("video: {}", f);
        }
        self.e.dibujo = None;
        self.e.aceleracion = None;
        self.e.motores = None;
        self.e.general = None;
        if let Err(e) = self.e.aparato.bus_maestro(false) {
            nv::eprintln!("video: AparatoBusMaestro(false): {:?} ({})", e, e.nombre());
        }
    }
}

impl Comun for Radeon {
    fn describir(&self) -> String {
        let e = &self.e;
        let mut s = String::new();
        self.etapas.informe(&mut s);
        e.memorias.vram.informe(&mut s);
        s.push_str(&format!("interrupción: {}\n", if e.interrupcion.is_some() { "MSI vinculada" } else { "sin interrupción" }));
        let partes = [
            e.motores.as_ref().map(|m| m.informe()),
            e.pantalla.as_ref().map(|p| p.informe(&*e.regs)),
            e.aceleracion.as_ref().map(|a| a.informe()),
            e.dibujo.as_ref().map(|d| d.informe()),
        ];
        for parte in partes.into_iter().flatten() {
            s.push_str(&parte);
            s.push('\n');
        }
        if let Some(v) = &self.video {
            s.push_str(&v.informe(&*e.regs));
            s.push('\n');
        }
        if let MicrocodigoVideo::Fallido(f) = &self.video_fw {
            s.push_str(&format!("video comprimido: {}\n", f));
        }
        for f in e.regs.faltas() {
            s.push_str(&format!("aviso registros: {}\n", f));
        }
        s
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    /// Una integrada es parte del procesador: no se puede quitar.
    fn ausente(&self) -> bool {
        !self.e.chip.integrada && !contesta(&self.e.regs)
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        if let Some(f) = self.apagar_isp() {
            notas.push(format!("FALLO al apagar el ISP de la cámara: {}", f));
        }
        self.isp.olvidar();
        arranque_general::dormir(&mut self.e);
        self.avisar_conectores(false);
        // La tarjeta pierde la corriente: el ventilador vuelve a su automático, y
        // al despertar el servicio pone otra vez lo que se le había fijado.
        if let Some(f) = self.soltar_ventilador() {
            notas.push(format!("FALLO al soltar el ventilador: {}", f));
        }
        let e = &self.e;
        // El próximo cuadro lo enciende otra vez.
        if let Some(f) = self.jpeg.as_mut().and_then(|j| j.apagar(&*e.regs, "la máquina se durmió").err()) {
            notas.push(format!("FALLO al apagar el JPEG: {}", f));
        }
        if let Some(f) = self.video.as_mut().and_then(|v| v.apagar(&*e.regs, "la máquina se durmió").err()) {
            notas.push(format!("FALLO al apagar el video: {}", f));
        }
        if let Some(f) = e.motores.as_ref().and_then(|m| m.suspender().err()) {
            notas.push(format!("FALLO al suspender el motor gráfico: {}", f));
        }
        if let Some(t) = &e.testigo {
            // SEGURIDAD: la página del testigo es solo de este módulo.
            unsafe { t.puntero().cast::<u64>().write_volatile(TESTIGO) };
        }
        e.memorias.vaciar_hdp();
        self.tabla_gart = e.memorias.copiar_gart();
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let conservado = self.video_conservado();
        if !conservado {
            self.olvidar_video();
        }
        let mut fallos = if conservado { self.reanudar_motores() } else { self.rehacer_grafica() };
        if let Some(Err(f)) = self.recargar_video() {
            fallos.push(format!("{}", f));
        }
        if let Some(a) = self.e.aceleracion.as_mut() {
            if let Err(f) = a.reanudar(&self.e.memorias) {
                fallos.push(format!("la aceleración: {}", f));
            }
        }
        if let Err(f) = arranque_general::despertar(&mut self.e) {
            fallos.push(format!("el arranque de los motores: {}", f));
        }
        if !conservado {
            // Se fueron con la energía.
            self.audio.clear();
            self.vsync_puesto.clear();
        }
        fallos.extend(self.reponer_avisos());
        let notas = fallos.into_iter().map(|f| format!("FALLO al reanudar {}", f)).collect();
        Ok(Reanudacion { retomado: !conservado, perdidas: 0, notas })
    }
}

impl ControladorVideo for Radeon {
    fn grafica(&self) -> String {
        match self.e.chip.nombre {
            "" => String::from("gráfica Radeon integrada"),
            n => format!("gráfica Radeon ({})", n),
        }
    }

    fn capacidades(&self) -> Capacidades {
        let con_motor = self.e.motores.is_some();
        let con_dibujo = self.e.dibujo.is_some();
        // Con la señal del firmware no hay más que un plano, y sin pantalla ni eso.
        let entera = self.e.pantalla.as_ref().is_some_and(|p| !p.solo_firmware());
        let puesta = self.e.pantalla.as_ref().and_then(|p| p.estado_actual()).map(|(_, s)| s.formato);
        let formatos = match puesta {
            Some(FormatoPixel::Xrgb2101010) if !entera => alloc::vec![Formato::Xrgb2101010],
            Some(_) if !entera => alloc::vec![Formato::Xrgb8888, Formato::Argb8888],
            _ => alloc::vec![Formato::Xrgb8888, Formato::Argb8888, Formato::Xrgb2101010],
        };
        Capacidades {
            pantallas: self.e.pantalla.as_ref().map_or(0, |p| if entera { p.salidas_maximas(&*self.e.regs) } else { p.salidas().len() } as u32),
            superpuestos: self.superpuestos(),
            cursor: self.lado_cursor().map(|l| (l, l)),
            lado_maximo: LADO_MAXIMO,
            formatos,
            vsync: con_motor && entera && self.e.interrupcion.is_some(),
            gama: if entera { ENTRADAS_GAMA } else { 0 },
            cambio_con_aviso: self.con_vsync(),
            inmediato: entera,
            matriz: entera,
            variable: entera,
            hdr: entera,
            bits: if entera { 12 } else { 8 },
            sonido: entera,
            importa: self.e.memorias.hay_sistema() && self.e.aceleracion.is_some(),
            mst: entera,
            operaciones: if self.e.aceleracion.is_some() {
                operaciones::LLENAR | operaciones::COPIAR | operaciones::MEZCLAR | operaciones::ESCALAR | operaciones::CONVERTIR
            } else {
                0
            },
            motores: if con_dibujo { alloc::vec![Motor::Graficos, Motor::Computo, Motor::Copias] } else { Vec::new() },
            dibuja: con_dibujo,
            arquitectura: String::from(self.e.motores.as_ref().filter(|_| con_dibujo).and_then(Motores::arquitectura).unwrap_or("")),
            codecs: self.codecs(),
            ..Capacidades::default()
        }
    }

    // --- Monitores ------------------------------------------------------------------------

    fn conectores(&mut self) -> Result<Vec<EstadoConector>, Fallo> {
        // La que entró sin pantalla no tiene dónde mostrar, y no es un fallo.
        if self.e.pantalla.is_none() && !self.e.chip.nombre.is_empty() {
            return Ok(Vec::new());
        }
        if let (Some(p), Some(atom)) = (self.e.pantalla.as_mut(), self.e.atom.as_mut()) {
            let n = p.mirar_redes(&*self.e.regs, atom);
            for nota in n.notas {
                self.diario.anotar(nota);
            }
            if n.cambio {
                self.olvidar_apagadas();
            }
        }
        Ok(self.pantalla()?.conectores(&*self.e.regs))
    }

    fn edid(&mut self, conector: u32) -> Result<Vec<u8>, Fallo> {
        Ok(self.pantalla()?.leer_edid(&*self.e.regs, conector as usize)?)
    }

    /// Con la señal del firmware el único modo es el que ya está; los demás
    /// los dice el monitor.
    fn modos(&mut self, conector: u32) -> Result<Option<Vec<Modo>>, Fallo> {
        if !self.solo_firmware() {
            return Ok(None);
        }
        Ok(Some(self.pantalla()?.modo_unico(conector as usize).into_iter().collect()))
    }

    fn encendidas(&self) -> Vec<Encendida> {
        let Some(p) = &self.e.pantalla else { return Vec::new() };
        p.salidas()
            .iter()
            .filter_map(|s| {
                Some(Encendida {
                    conector: s.conector as u32,
                    modo: p.modo_de(s).ok()?,
                    senal: senal(s),
                    reloj_khz: s.reloj_khz,
                    superficie: p.imagen_de(s),
                })
            })
            .collect()
    }

    fn i2c_monitor(&mut self, conector: u32, direccion: u8, escribir: &[u8], leer: &mut [u8]) -> Result<(), Fallo> {
        Ok(self.pantalla()?.i2c(&*self.e.regs, conector as usize, direccion, escribir, leer)?)
    }

    // --- El procesador de imagen de la cámara ----------------------------------------------

    fn quiere_gpio(&self) -> bool {
        self.e.general.as_ref().and_then(General::isp).is_some()
    }

    fn dar_gpio(&mut self, gpio: Arc<dyn FuenteGpio>) {
        self.gpio = Some(gpio);
    }

    fn con_puerta_isp(&mut self, usar: &mut dyn FnMut(&mut dyn PuertaIsp)) -> bool {
        let Some(buzon) = self.e.general.as_ref().and_then(General::isp) else { return false };
        let (e, firmware) = (&self.e, &self.firmware);
        let gart = e.memorias.gart();
        let cargar = || -> R<()> {
            let archivo = firmware.leer_ya(isp::FIRMWARE).map_err(|f| Falla::nueva(format!("{}", f)))?;
            let codigo = carga::codigo(isp::FIRMWARE, &archivo)?;
            let motores = e.motores.as_ref().ok_or_else(|| Falla::nueva("sin los motores de la gráfica no hay PSP que lo cargue"))?;
            let (lugar, estado) = motores.cargar_aparte(&e.memorias, isp::TIPO_PSP, codigo)?;
            if estado != 0 {
                return Err(Falla::nueva(format!("el PSP no lo cargó: estado {estado:#x}, lugar {lugar:#x}")));
            }
            Ok(())
        };
        let fijar = |m: &Memoria, largo: u64, bus: &mut [u64]| e.memorias.fijar_ajena(m, largo, bus);
        let piezas = isp::Piezas {
            regs: &*e.regs,
            gart: gart.as_deref(),
            fijar: &fijar,
            cargar: &cargar,
            sesion: e.motores.as_ref().and_then(Motores::sesion_psp),
            gpio: self.gpio.as_deref(),
            buzon,
        };
        usar(&mut isp::Puerta { isp: &mut self.isp, piezas });
        true
    }

    // --- Memoria --------------------------------------------------------------------------

    fn crear_bufer(&mut self, pedido: &PedidoBufer) -> Result<BuferCreado, Fallo> {
        let mut nv12 = None;
        let (ancho, alto, paso, formato, bytes) = match &pedido.forma {
            Some(f) if matches!(f.formato, Formato::Nv12 | Formato::P010) => {
                let lado = jpeg::LADO_MAXIMO;
                if f.ancho == 0 || f.alto == 0 || f.ancho > lado || f.alto > lado {
                    return Err(argumento(format!("cuadro de {}×{}: cada lado va de 1 a {}", f.ancho, f.alto, lado)));
                }
                let paso = (f.ancho * f.formato.bytes()).next_multiple_of(PASO);
                let forma = Nv12 { ancho: f.ancho, alto: f.alto, paso, diez: f.formato == Formato::P010 };
                let bytes = forma.croma() / 2 * 3;
                nv12 = Some(forma);
                (bytes.div_ceil(4), 1, forma.paso, FormatoPixel::Xrgb8888, u64::from(bytes))
            }
            Some(f) => {
                let formato = f.formato.pixel().ok_or_else(|| Fallo::no_soportado(&format!("una superficie {:?}", f.formato)))?;
                if f.ancho == 0 || f.alto == 0 || f.ancho > LADO_MAXIMO || f.alto > LADO_MAXIMO {
                    return Err(argumento(format!("superficie de {}×{}: cada lado va de 1 a {}", f.ancho, f.alto, LADO_MAXIMO)));
                }
                let paso = (f.ancho * 4).next_multiple_of(PASO);
                (f.ancho, f.alto, paso, formato, u64::from(paso) * u64::from(f.alto))
            }
            None => {
                if pedido.bytes == 0 || pedido.bytes > 1 << 30 {
                    return Err(argumento(format!("búfer de {} bytes: va de 1 byte a 1 GiB", pedido.bytes)));
                }
                let ancho = pedido.bytes.div_ceil(4) as u32;
                (ancho, 1, ancho * 4, FormatoPixel::Xrgb8888, pedido.bytes)
            }
        };
        let memorias = &self.e.memorias;
        let clonar = |m: &Memoria, desde: u64, largo: usize| {
            m.clonar(CLON_REBANADA, desde, largo as u64).map_err(|e| Fallo::sistema("MemoriaClonar", e))
        };
        let (almacen, direccion, largo, rebanada) = match pedido.donde {
            Donde::Sistema => {
                let b = memorias.reservar_sistema(bytes as usize, 4096).map_err(memoria)?;
                let (m, desde) = b.memoria();
                let rebanada = clonar(m, desde, b.largo())?;
                let (d, l) = (b.direccion(), b.largo());
                (Almacen::Sistema(Rc::new(b)), d, l, rebanada)
            }
            Donde::Video => {
                // Con la memoria alineada, la gráfica la traduce en bloques grandes.
                let alineada = if bytes >= 2 << 20 { 2 << 20 } else if bytes >= 64 << 10 { 64 << 10 } else { 4096 };
                let b = memorias
                    .reservar_video(bytes as usize, alineada)
                    .or_else(|_| memorias.reservar_video(bytes as usize, 4096))
                    .map_err(memoria)?;
                let rebanada = clonar(memorias.vram.memoria(), b.desplazamiento(), b.largo())?;
                let (d, l) = (b.direccion(), b.largo());
                (Almacen::Video(Rc::new(b)), d, l, rebanada)
            }
        };
        let id = self.siguiente_bufer;
        self.siguiente_bufer = id.checked_add(1).ok_or_else(|| Fallo::nuevo(Causa::Lleno, "se acabaron los números de búfer"))?;
        self.bufers.insert(id, Reservado { superficie: Superficie { direccion, ancho, alto, paso, formato }, almacen, nv12 });
        Ok(BuferCreado { id, paso: if pedido.forma.is_some() { paso } else { 0 }, bytes: largo as u64, direccion, memoria: rebanada })
    }

    /// La pantalla no lee la memoria del sistema: lo importado se copia a un
    /// búfer de video para mostrarlo.
    fn importar(&mut self, pedido: &PedidoImportar<'_>) -> Result<BuferCreado, Fallo> {
        let f = &pedido.forma;
        let formato = f.formato.pixel().ok_or_else(|| Fallo::no_soportado(&format!("importar una superficie {:?}", f.formato)))?;
        if f.ancho == 0 || f.alto == 0 || f.ancho > LADO_MAXIMO || f.alto > LADO_MAXIMO {
            return Err(argumento(format!("superficie de {}×{}: cada lado va de 1 a {}", f.ancho, f.alto, LADO_MAXIMO)));
        }
        let (paso, fila) = (pedido.paso, f.ancho * 4);
        if paso % PASO != 0 || paso < fila {
            return Err(argumento(format!("paso de {paso} bytes: debe ser múltiplo de {PASO} y de al menos {fila}")));
        }
        let precisos = u64::from(paso) * u64::from(f.alto - 1) + u64::from(fila);
        if pedido.bytes < precisos {
            return Err(argumento(format!("la superficie ocupa {precisos} bytes y se dieron {}", pedido.bytes)));
        }
        let largo = precisos.next_multiple_of(4096);
        if pedido.desde % 4096 != 0 {
            return Err(argumento(format!("la superficie empieza en {:#x}, que no es el principio de una página", pedido.desde)));
        }
        let b = self.e.memorias.importar(pedido.memoria, pedido.desde, largo)?;
        let suya = b.memoria().0.clonar(CLON_REBANADA, 0, largo).map_err(|e| Fallo::sistema("MemoriaClonar", e))?;
        let direccion = b.direccion();
        let id = self.siguiente_bufer;
        self.siguiente_bufer = id.checked_add(1).ok_or_else(|| Fallo::nuevo(Causa::Lleno, "se acabaron los números de búfer"))?;
        let superficie = Superficie { direccion, ancho: f.ancho, alto: f.alto, paso, formato };
        self.bufers.insert(id, Reservado { superficie, almacen: Almacen::Sistema(Rc::new(b)), nv12: None });
        Ok(BuferCreado { id, paso, bytes: largo, direccion, memoria: suya })
    }

    fn destruir_bufer(&mut self, bufer: u32) -> Result<(), Fallo> {
        self.superficie(bufer)?;
        self.bufers.remove(&bufer);
        // Lo que ya no existe no se puede reponer.
        for p in self.puestos.values_mut() {
            p.imagen = p.imagen.filter(|b| *b != bufer);
            p.encima.retain(|_, e| e.bufer != bufer);
            p.cursor = p.cursor.filter(|c| c.bufer != bufer);
        }
        Ok(())
    }

    fn imagen_nucleo(&self, bufer: u32) -> Option<(&Memoria, u64)> {
        match &self.bufers.get(&bufer)?.almacen {
            Almacen::Video(b) => Some((self.e.memorias.vram.memoria(), b.desplazamiento())),
            Almacen::Sistema(_) => None,
        }
    }

    fn memoria(&self) -> EstadoMemoria {
        let v = &self.e.memorias.vram;
        let sistema = self.bufers.values().map(|r| match &r.almacen {
            Almacen::Sistema(b) => b.largo() as u64,
            Almacen::Video(_) => 0,
        });
        EstadoMemoria { video: v.total, visible: v.visible, video_libre: v.libre(), sistema: sistema.sum() }
    }

    // --- Pantalla -------------------------------------------------------------------------

    fn comprobar(&mut self, cambios: &[CambioPantalla]) -> Result<(), Fallo> {
        let conectores = self.pantalla()?.conectores(&*self.e.regs);
        self.alcanzan_tuberias(cambios)?;
        for c in cambios {
            self.revisar_cambio(c)?;
            if let (None, Some(true)) = (&c.senal, c.variable) {
                self.pantalla()?.admite_variable(&*self.e.regs, &self.salida(c.conector)?)?;
            }
            let Some(Senal::Encender(e)) = &c.senal else { continue };
            if !conectores.iter().any(|x| x.id == c.conector && x.conectado) {
                return Err(argumento(format!("el conector {} no tiene nada enchufado", c.conector)));
            }
            let igual = |m: &Modo| Modo { vic: 0, preferido: false, ..*m } == Modo { vic: 0, preferido: false, ..e.modo };
            let visto = self.encendidas().iter().any(|x| x.conector == c.conector && igual(&x.modo));
            let bytes = match &e.monitor {
                Some(b) => b.clone(),
                None if visto
                    && matches!(e.codificacion, Codificacion::Automatica | Codificacion::Rgb)
                    && colores(e) == (Colores { bits: e.bits, codificacion: e.codificacion, ..Colores::default() })
                    && e.bits <= 8 => continue,
                None => self.edid(c.conector)?,
            };
            let monitor = Edid::leer(&bytes)?;
            if !visto && !monitor.modos().iter().chain(monitor.modos_420().iter()).any(igual) {
                return Err(argumento(format!("el monitor del conector {} no declara el modo {:?}", c.conector, e.modo)));
            }
            self.pantalla()?.revisar_modo(&*self.e.regs, c.conector as usize, &e.modo, &monitor, &colores(e))?;
        }
        Ok(())
    }

    fn aplicar(&mut self, cambios: &[CambioPantalla], cuando: Cuando) -> Result<(), Fallo> {
        // Si entra en el blanqueo y si se espera a verlo.
        let como = match cuando {
            Cuando::Ahora | Cuando::Inmediato => (false, false),
            Cuando::EnVsync => (true, true),
            Cuando::ConAviso(_) if self.con_vsync() => (true, false),
            Cuando::ConAviso(_) => return Err(Fallo::no_soportado("avisar cuándo entra un cambio sin la interrupción de la gráfica")),
        };
        for c in cambios {
            self.revisar_cambio(c)?;
            if cuando == Cuando::Inmediato {
                self.revisar_inmediato(c)?;
            }
        }
        // La pantalla lee la memoria directamente: que ya esté lo escrito.
        self.e.memorias.vaciar_hdp();
        let antes = self.puestos.clone();
        let mut hechos = Vec::new();
        for c in cambios {
            let Err(mut fallo) = self.hacer(c, como, &mut hechos) else { continue };
            // La parte que falló ya volvió sola a lo suyo; faltan las anteriores.
            let nada = Puesto::default();
            for (conector, hecho) in hechos.into_iter().rev() {
                if let Err(f) = self.deshacer(conector, hecho, antes.get(&conector).unwrap_or(&nada)) {
                    fallo.texto.push_str(&format!("; y al volver a lo anterior: {}", f));
                }
            }
            self.puestos = antes;
            return Err(fallo);
        }
        if let Cuando::ConAviso(marca) = cuando {
            for c in cambios {
                self.avisos.push((c.conector, marca));
                if !matches!(c.senal, Some(Senal::Apagar)) {
                    self.ajustar_vsync(c.conector)?;
                }
            }
        }
        Ok(())
    }

    fn terminar_cambio(&mut self, conector: u32) -> Result<(), Fallo> {
        let Ok(salida) = self.salida(conector) else { return Ok(()) };
        Ok(self.pantalla()?.terminar_cambio(&*self.e.regs, &salida)?)
    }

    fn mover_cursor(&mut self, conector: u32, x: i32, y: i32) -> Result<(), Fallo> {
        let salida = self.salida(conector)?;
        let p = self.e.pantalla.as_mut().ok_or_else(|| falta("la pantalla"))?;
        Ok(p.mover_cursor(&*self.e.regs, &salida, x, y)?)
    }

    fn esperar_vsync(&mut self, conector: u32) -> Result<i64, Fallo> {
        let salida = self.salida(conector)?;
        self.pantalla()?.esperar_vsync(&*self.e.regs, &salida)?;
        Ok(Instante::ahora().como_ns())
    }

    fn avisar_vsync(&mut self, conector: u32, si: bool) -> Result<bool, Fallo> {
        let si = si && self.con_vsync();
        if si { self.vsync.insert(conector) } else { self.vsync.remove(&conector) };
        self.ajustar_vsync(conector)?;
        Ok(si)
    }

    /// Si la superficie tiene algo que mostrar y lo que sale es todo negro,
    /// enciende de nuevo la salida; si sigue negra lo dice en vez de darlo por
    /// hecho (E-272).
    fn comprobar_imagen(&mut self, _conector: u32, bufer: u32) -> Result<Option<String>, Fallo> {
        let Some(r) = self.bufers.get(&bufer) else { return Ok(None) };
        let Almacen::Video(b) = &r.almacen else { return Ok(None) };
        let (base, s) = (b.puntero(), &r.superficie);
        let visible = |x: u32, y: u32| {
            let lugar = y as usize * s.paso as usize + x as usize * 4;
            // SEGURIDAD: `x` e `y` caen dentro de la superficie, que ocupa
            // `paso * alto` bytes de este búfer, mapeado mientras exista.
            unsafe { core::ptr::read_volatile(base.add(lugar).cast::<u32>()) & 0x00ff_ffff != 0 }
        };
        // Al centro de cada cuadro de la cuadrícula.
        let punto = |i: u32, lado: u32| (u64::from(2 * i + 1) * u64::from(lado) / u64::from(2 * MUESTRAS)) as u32;
        if !(0..MUESTRAS).any(|j| (0..MUESTRAS).any(|i| visible(punto(i, s.ancho), punto(j, s.alto)))) {
            return Ok(None);
        }
        let (Some(p), Some(atom)) = (self.e.pantalla.as_mut(), self.e.atom.as_mut()) else { return Ok(None) };
        p.asegurar_imagen(&*self.e.regs, atom)
            .map_err(|f| hardware(format!("la imagen no sale por la pantalla: {}\n{}", f, p.informe(&*self.e.regs))))
    }

    fn restaurar(&mut self) -> Vec<Fallo> {
        let mut fallos = Vec::new();
        for (conector, puesto) in core::mem::take(&mut self.puestos) {
            // Si la salida ya no está, no queda nada que quitar.
            if self.salida(conector).is_err() {
                continue;
            }
            if puesto.cursor.is_some() {
                fallos.extend(self.poner_cursor(conector, None).err().map(|f| f.en("apagar el cursor")));
            }
            for nivel in puesto.encima.into_keys() {
                fallos.extend(self.poner_encima(conector, nivel, None).err().map(|f| f.en("apagar el plano")));
            }
        }
        if let (Some(p), Some(atom)) = (self.e.pantalla.as_mut(), self.e.atom.as_mut()) {
            fallos.extend(p.restaurar(&*self.e.regs, atom).err().map(|f| Fallo::from(f).en("restaurar la pantalla")));
        }
        fallos
    }

    fn asegurar_imagen(&mut self) -> Result<Option<String>, Fallo> {
        let (Some(p), Some(atom)) = (self.e.pantalla.as_mut(), self.e.atom.as_mut()) else { return Ok(None) };
        Ok(p.asegurar_imagen(&*self.e.regs, atom)?)
    }

    fn encender_audio(&mut self, conector: u32, monitor: &AudioMonitor) -> Result<(), Fallo> {
        self.apagar_audio(conector);
        let salida = self.salida(conector)?;
        if !senal(&salida).lleva_sonido() {
            return Err(Fallo::no_soportado("el sonido por una señal DVI"));
        }
        if self.solo_firmware() {
            return Err(Fallo::no_soportado("el sonido por el cable en esta generación"));
        }
        audio::encender(&*self.e.regs, &salida, monitor, &self.audio)?;
        self.audio.push(salida);
        Ok(())
    }

    fn apagar_audio(&mut self, conector: u32) {
        let Some(i) = self.audio.iter().position(|s| s.conector == conector as usize) else { return };
        audio::apagar(&*self.e.regs, &self.audio.remove(i));
        audio::repartir_reloj(&*self.e.regs, &self.audio);
    }

    fn brillo(&mut self, conector: u32) -> Result<u16, Fallo> {
        Ok(self.pantalla()?.brillo(&*self.e.regs, conector as usize)?)
    }

    fn fijar_brillo(&mut self, conector: u32, brillo: u16) -> Result<(), Fallo> {
        Ok(self.pantalla()?.fijar_brillo(&*self.e.regs, conector as usize, brillo)?)
    }

    // --- Operaciones 2D -------------------------------------------------------------------

    fn operar(&mut self, o: &Operacion2d) -> Result<u64, Fallo> {
        let buscar = |id: u32| {
            let r = self.bufers.get(&id).ok_or_else(|| argumento(format!("no existe el búfer {}", id)))?;
            if r.nv12.is_some() {
                return Err(Fallo::no_soportado("las operaciones 2D con un cuadro NV12"));
            }
            Ok::<_, Fallo>((r.almacen.bufer(), r.superficie))
        };
        let (destino_bufer, destino_superficie) = buscar(o.destino)?;
        let origen = if matches!(o.que, Que2d::Llenar { .. }) { None } else { Some(buscar(o.origen)?) };
        let acel = self.e.aceleracion.as_mut().ok_or_else(|| falta("la aceleración"))?;
        let equipo = EquipoAcel { anillos: anillos(&self.e.motores), memoria: &self.e.memorias };
        let destino = Imagen::de(&*destino_bufer, &destino_superficie)?;
        let (desde, hasta) = (rect(&o.desde), rect(&o.hasta));
        let valla = match (o.que, &origen) {
            (Que2d::Llenar { color }, _) => acel.llenar(&equipo, destino, hasta, color)?,
            (que, Some((bufer, superficie))) => {
                let origen = Imagen::de(&**bufer, superficie)?;
                match que {
                    Que2d::Mezclar { alfa } => acel.mezclar(&equipo, destino, hasta.x, hasta.y, origen, desde, alfa)?,
                    Que2d::Convertir => acel.convertir(&equipo, destino, hasta.x, hasta.y, origen, desde)?,
                    Que2d::Escalar { bilineal } => {
                        let filtro = if bilineal { Filtro::Bilineal } else { Filtro::Vecino };
                        acel.escalar(&equipo, destino, hasta, origen, desde, filtro)?
                    }
                    _ => acel.copiar(&equipo, destino, hasta.x, hasta.y, origen, desde)?,
                }
            }
            (que, None) => return Err(argumento(format!("la operación {:?} necesita un origen", que))),
        };
        self.ultima_valla = valla.0;
        Ok(valla.0)
    }

    fn esperar_valla(&mut self, motor: Option<Motor>, valla: u64, plazo_us: u64) -> Result<(), Fallo> {
        let Some(motor) = motor else {
            if valla <= self.vallas_perdidas {
                return Err(hardware(format!("la valla {} es de antes de recuperar un motor: la operación pudo no hacerse", valla)));
            }
            let acel = self.e.aceleracion.as_mut().ok_or_else(|| falta("la aceleración"))?;
            let equipo = EquipoAcel { anillos: anillos(&self.e.motores), memoria: &self.e.memorias };
            return Ok(acel.esperar(&equipo, Valla(valla), plazo_us)?);
        };
        let anillo = anillos(&self.e.motores).anillo(motor).ok_or_else(|| falta("el anillo pedido"))?;
        Ok(anillo.esperar(Valla(valla), plazo_us)?)
    }

    fn terminar(&mut self) -> Result<(), Fallo> {
        let Some(acel) = self.e.aceleracion.as_mut() else { return Ok(()) };
        let equipo = EquipoAcel { anillos: anillos(&self.e.motores), memoria: &self.e.memorias };
        Ok(acel.esperar(&equipo, Valla(u64::MAX), PLAZO_US)?)
    }

    // --- Clientes -------------------------------------------------------------------------

    fn abrir_cliente(&mut self) -> Result<u32, Fallo> {
        self.con_dibujo(|d, g, mem| d.abrir(g, mem))
    }

    fn cerrar_cliente(&mut self, cliente: u32) -> Result<(), Fallo> {
        let codecs = match self.jpeg.as_mut() {
            Some(j) => j.cerrar_cliente(&*self.e.regs, &self.e.memorias, cliente),
            None => Ok(()),
        };
        let turno = self.turno_del_video();
        let de_video = match self.video.as_mut() {
            Some(v) => v.cerrar_cliente(&*self.e.regs, &self.e.memorias, cliente),
            None => Ok(()),
        };
        let devuelto = self.devolver_el_motor();
        if self.e.dibujo.is_some() {
            self.con_dibujo(|d, g, _| d.cerrar(g, cliente))?;
        }
        codecs.and(de_video)?;
        turno.and(devuelto)
    }

    fn mapear(&mut self, cliente: u32, bufer: u32, direccion: u64, escribir: bool, ejecutar: bool) -> Result<(), Fallo> {
        let bufer = self.superficie(bufer)?.almacen.bufer();
        self.con_dibujo(|d, _, _| d.mapear(cliente, direccion, bufer, escribir, ejecutar))
    }

    fn desmapear(&mut self, cliente: u32, direccion: u64) -> Result<(), Fallo> {
        self.con_dibujo(|d, g, _| d.desmapear(g, cliente, direccion))
    }

    fn ordenar(&mut self, cliente: u32, motor: Motor, palabras: &[u32]) -> Result<u64, Fallo> {
        self.con_dibujo(|d, g, mem| d.ordenar(g, mem, cliente, motor, palabras))
    }

    fn dibujar(&mut self, cliente: u32, cuadro: &Cuadro) -> Result<u64, Fallo> {
        self.con_dibujo(|d, g, mem| d.dibujar_cliente(g, mem, cliente, cuadro))
    }

    fn estado_trabajo(&mut self, trabajo: u64) -> Result<EstadoTrabajo, Fallo> {
        let desconocido = || argumento(format!("no se conoce el trabajo {:#x}", trabajo));
        let como = if jpeg::es_trabajo(trabajo) {
            Some(self.jpeg.as_mut().ok_or_else(desconocido)?.como(&*self.e.regs, &self.e.memorias, trabajo)?)
        } else if video::es_trabajo(trabajo) {
            Some(self.video.as_mut().ok_or_else(desconocido)?.como(&*self.e.regs, trabajo)?)
        } else {
            None
        };
        if let Some(como) = como {
            return Ok(match como {
                Como::EnCurso => EstadoTrabajo::EnCurso,
                Como::Terminado => EstadoTrabajo::Terminado,
                Como::Fallido(f) => EstadoTrabajo::Fallido(f.into()),
            });
        }
        Ok(match self.con_dibujo(|d, g, _| d.estado(g, trabajo))? {
            Estado::EnCurso => EstadoTrabajo::EnCurso,
            Estado::Terminado => EstadoTrabajo::Terminado,
            Estado::Fallido(f) => EstadoTrabajo::Fallido(f.into()),
        })
    }

    fn esperar_trabajo(&mut self, trabajo: u64) -> Result<(), Fallo> {
        if jpeg::es_trabajo(trabajo) {
            let j = self.jpeg.as_mut().ok_or_else(|| argumento(format!("no se conoce el trabajo {:#x}", trabajo)))?;
            return Ok(j.esperar(&*self.e.regs, &self.e.memorias, trabajo)?);
        }
        if video::es_trabajo(trabajo) {
            let v = self.video.as_mut().ok_or_else(|| argumento(format!("no se conoce el trabajo {:#x}", trabajo)))?;
            return Ok(v.esperar(&*self.e.regs, trabajo)?);
        }
        let r = self.con_dibujo(|d, g, _| d.esperar(g, trabajo));
        if let Some(g) = self.e.motores.as_ref().and_then(Motores::renoir)
            && let Some(aviso) = g.llevar_ritmo(Instante::ahora().como_ns() as u64 / 1000)
        {
            self.diario.avisar(aviso);
        }
        r
    }

    // --- Video ----------------------------------------------------------------------------

    fn abrir_codec(&mut self, cliente: u32, pedido: &PedidoCodec) -> Result<u32, Fallo> {
        let estandar = match pedido.norma {
            Norma::H264 => Some(Estandar::H264),
            Norma::H265 => Some(Estandar::H265),
            Norma::Vp9 => Some(Estandar::Vp9),
            Norma::Av1 => Some(Estandar::Av1),
            _ => None,
        };
        if let Some(estandar) = estandar.filter(|_| !pedido.codifica) {
            return self.abrir_video(cliente, pedido, estandar);
        }
        if pedido.codifica && matches!(pedido.norma, Norma::H264 | Norma::H265 | Norma::Av1) {
            return self.abrir_codificador(cliente, pedido);
        }
        if !self.hay_jpeg() {
            return Err(Fallo::no_soportado("el video comprimido en esta gráfica"));
        }
        if pedido.norma != Norma::Jpeg || pedido.codifica {
            let que = if pedido.codifica { "codificar" } else { "decodificar" };
            return Err(Fallo::no_soportado(&format!("{} {:?}", que, pedido.norma)));
        }
        if pedido.formato != Formato::Nv12 {
            return Err(Fallo::no_soportado(&format!("decodificar JPEG a {:?}", pedido.formato)));
        }
        let lado = jpeg::LADO_MAXIMO;
        if pedido.ancho == 0 || pedido.alto == 0 || pedido.ancho > lado || pedido.alto > lado {
            return Err(argumento(format!("códec de {}×{}: cada lado va de 1 a {}", pedido.ancho, pedido.alto, lado)));
        }
        // En VCN 1 el JPEG va dentro del motor de video y pide su microcódigo.
        if matches!(self.jpeg_de(), Some((jpeg::Forma::DeVideo(_), _))) {
            self.entregar_video()?;
        }
        self.soltar_jpeg_colgado()?;
        let sin = || Fallo::no_soportado("el video comprimido en esta gráfica");
        if self.jpeg.is_none() {
            let (forma, corriente) = self.jpeg_de().ok_or_else(sin)?;
            let graficos9 = self.del_video.graficos.0 == 9;
            self.jpeg = Some(Jpeg::nuevo(&self.e.memorias, forma, corriente, graficos9).map_err(memoria)?);
        }
        let j = self.jpeg.as_mut().ok_or_else(sin)?;
        Ok(j.abrir(&*self.e.regs, cliente, pedido.ancho, pedido.alto)?)
    }

    fn cerrar_codec(&mut self, codec: u32) -> Result<(), Fallo> {
        if video::es_codec(codec) {
            self.turno_del_video()?;
            let v = self.video.as_mut().ok_or_else(|| argumento(format!("no existe el códec {}", codec)))?;
            return Ok(v.cerrar(&*self.e.regs, &self.e.memorias, codec)?);
        }
        let j = self.jpeg.as_mut().ok_or_else(|| argumento(format!("no existe el códec {}", codec)))?;
        j.cerrar(&*self.e.regs, &self.e.memorias, codec)?;
        self.devolver_el_motor()
    }

    fn decodificar(&mut self, codec: u32, cuadro: &Decodificar<'_>) -> Result<u64, Fallo> {
        if video::es_codec(codec) {
            self.turno_del_video()?;
        } else {
            self.turno_del_jpeg()?;
        }
        let r = self.superficie(cuadro.destino)?;
        let forma = r.nv12.ok_or_else(|| argumento(format!("el búfer {} no es un cuadro NV12", cuadro.destino)))?;
        if video::es_codec(codec) {
            let destino = DestinoVideo {
                id: cuadro.destino,
                bufer: r.almacen.bufer(),
                paso: forma.paso,
                croma: forma.croma(),
                diez: forma.diez,
            };
            let v = self.video.as_mut().ok_or_else(|| argumento(format!("no existe el códec {}", codec)))?;
            let (regs, memorias) = (&*self.e.regs, &self.e.memorias);
            return Ok(v.decodificar(regs, memorias, codec, cuadro.datos, &destino, cuadro.referencias)?);
        }
        if forma.diez {
            return Err(argumento(format!("el búfer {} es de 10 bits: el JPEG sale a NV12", cuadro.destino)));
        }
        let destino = Destino { bufer: r.almacen.bufer(), ancho: forma.ancho, alto: forma.alto, paso: forma.paso, croma: forma.croma() };
        let j = self.jpeg.as_mut().ok_or_else(|| argumento(format!("no existe el códec {}", codec)))?;
        Ok(j.decodificar(&*self.e.regs, &self.e.memorias, codec, cuadro.datos, &destino)?)
    }

    fn codificar(&mut self, codec: u32, cuadro: &Codificar) -> Result<u64, Fallo> {
        self.turno_del_video()?;
        let desconocido = || argumento(format!("no existe el códec {}", codec));
        let (ancho, alto, diez) =
            self.video.as_ref().and_then(|v| v.forma_de_codificador(codec)).ok_or_else(desconocido)?;
        let r = self.superficie(cuadro.origen)?;
        let forma = r.nv12.ok_or_else(|| argumento(format!("el búfer {} no es un cuadro NV12", cuadro.origen)))?;
        let z = cuadro.zona;
        if forma.ancho != ancho || forma.alto != alto || forma.diez != diez {
            return Err(argumento(format!(
                "el búfer {} es de {}×{} y el códec se abrió para {}×{} de {} bits",
                cuadro.origen,
                forma.ancho,
                forma.alto,
                ancho,
                alto,
                if diez { 10 } else { 8 }
            )));
        }
        if (z.x, z.y, z.ancho, z.alto) != (0, 0, ancho, alto) {
            return Err(Fallo::no_soportado("codificar solo una zona del cuadro"));
        }
        let bufer = r.almacen.bufer();
        let origen = Origen {
            luz: bufer.direccion(),
            color: bufer.direccion() + u64::from(forma.croma()),
            paso: forma.paso / if diez { 2 } else { 1 },
        };
        let v = self.video.as_mut().ok_or_else(desconocido)?;
        Ok(v.codificar(&*self.e.regs, &self.e.memorias, codec, &origen, bufer, cuadro.clave)?)
    }

    fn tomar_codificado(&mut self, codec: u32, trabajo: u64) -> Result<Codificado, Fallo> {
        let v = self.video.as_mut().ok_or_else(|| argumento(format!("no existe el códec {}", codec)))?;
        Ok(v.tomar_codificado(&*self.e.regs, codec, trabajo)?)
    }

    // --- Vida de la gráfica ---------------------------------------------------------------

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Vec<Suceso> {
        if numero == AVISO_PASO {
            return self.seguir_arranque();
        }
        let mut sucesos = Vec::new();
        let mut de_pantalla = false;
        if let Some(m) = &self.e.motores {
            for suceso in m.interrupcion() {
                match suceso {
                    Evento::FalloMemoria(f) => sucesos.push(Suceso::Aviso(format!("aviso de la gráfica: {}", f.texto()))),
                    Evento::OrdenRechazada(t) => sucesos.push(Suceso::Aviso(format!("aviso de la gráfica: {}", t))),
                    Evento::Pantalla(_) => de_pantalla = true,
                    Evento::Valla(_) | Evento::Otro(_) => {}
                }
            }
            if let Some(d) = self.e.dibujo.as_mut() {
                d.atender(&Vigilada { gpu: m, recuperado: &self.motor_recuperado });
            }
        } else if let Some(c) = self.e.general.as_ref().and_then(General::arrancando) {
            // Todavía no hay trabajos de nadie: lo único que importa es la pantalla.
            de_pantalla = c.interrupcion().iter().any(|e| matches!(e, Evento::Pantalla(_)));
        }
        if let Some(i) = &self.e.interrupcion {
            if let Err(e) = i.confirmar() {
                sucesos.push(Suceso::Aviso(format!("FALLO interrupción: InterrupcionConfirmar: {:?} ({})", e, e.nombre())));
            }
        }
        self.tras_recuperar();
        if de_pantalla {
            self.atender_pantalla(&mut sucesos);
        }
        sucesos
    }

    fn vigilar(&mut self) -> Vec<Suceso> {
        if let Some(aviso) = self.atender_ventilador() {
            return alloc::vec![Suceso::Aviso(aviso)];
        }
        if let Some(j) = self.jpeg.as_mut() {
            // Uno que pasó su plazo se corta aunque nadie lo espere.
            j.recoger(&*self.e.regs, &self.e.memorias);
        }
        if let Some(v) = self.video.as_mut() {
            v.recoger(&*self.e.regs);
        }
        // Un cambio cuyo aviso se perdió no deja esperando a nadie.
        let mut sucesos = self.entraron(|_| true, Instante::ahora().como_ns());
        if let Err(f) = self.soltar_jpeg_colgado() {
            sucesos.push(Suceso::Aviso(format!("{}", f)));
            return sucesos;
        }
        if self.e.general.as_ref().is_some_and(General::leyendo) {
            sucesos.extend(self.seguir_arranque());
            return sucesos;
        }
        if let Some(del_video) = self.sucesos_del_video() {
            sucesos.extend(del_video);
            return sucesos;
        }
        let Some(m) = &self.e.motores else { return sucesos };
        let ahora = Instante::ahora().como_ns() as u64 / 1000;
        if let Some(aviso) = m.renoir().and_then(|g| g.aflojar_ritmo(ahora, nv::medir::activa())) {
            sucesos.push(Suceso::Aviso(aviso));
        }
        let Some(hecho) = m.vigilar(ahora) else { return sucesos };
        self.motor_recuperado.set(true);
        if let Some(d) = self.e.dibujo.as_mut() {
            // Primero recoge lo que se perdió y después vuelve a contar con
            // los motores.
            d.atender(&Vigilada { gpu: m, recuperado: &self.motor_recuperado });
            d.motores_repuestos();
        }
        self.tras_recuperar();
        sucesos.extend([Suceso::Aviso(format!("aviso de la gráfica: {}", hecho)), Suceso::Recuperado { perdio_memoria: false }]);
        sucesos.extend(self.ultimo_recurso());
        sucesos
    }

    fn reiniciar(&mut self) -> Result<Vec<Suceso>, Fallo> {
        if self.e.general.is_none() {
            return Err(Fallo::no_soportado("reiniciar la gráfica"));
        }
        if !self.e.chip.integrada {
            return self.reiniciar_tarjeta();
        }
        let Some(m) = self.e.motores.as_ref().and_then(Motores::general) else {
            return Err(falta("el motor gráfico").into());
        };
        let hecho = m.reiniciar_integrada()?;
        self.motor_recuperado.set(true);
        if let (Some(d), Some(gpu)) = (self.e.dibujo.as_mut(), self.e.motores.as_ref()) {
            d.atender(&Vigilada { gpu, recuperado: &self.motor_recuperado });
            d.motores_repuestos();
        }
        self.tras_recuperar();
        Ok(alloc::vec![Suceso::Aviso(format!("la gráfica: {}", hecho)), Suceso::Recuperado { perdio_memoria: false }])
    }

    fn fijar_perfil(&mut self, perfil: Perfil) -> Result<(), Fallo> {
        let energia = self.e.energia.as_ref().ok_or_else(|| Fallo::no_soportado("elegir cuánto rinde la gráfica"))?;
        energia.fijar_perfil(&*self.e.regs, perfil).map_err(Fallo::from)
    }

    fn fijar_ventilador(&mut self, como: &Ventilacion) -> Result<(), Fallo> {
        if *como == Ventilacion::Automatica {
            return match self.soltar_ventilador() {
                Some(f) => Err(f.into()),
                None => Ok(()),
            };
        }
        let regs = self.e.regs.clone();
        let tarjeta = self.e.energia.as_mut().and_then(|e| e.tarjeta().ok()).ok_or_else(|| sin_tarjeta("gobernar el ventilador"))?;
        let (antes, guardia) = match self.ventilador.take() {
            Some((antes, g)) => (Some(antes), g),
            None => (None, Guardia::nueva(&regs, tarjeta.devolucion(&regs)?)?),
        };
        guardia.atender();
        let hecho = tarjeta.fijar_ventilador(&*regs, como.clone());
        // Con un fallo que no llegó a soltarlo sigue lo de antes, y su guardia.
        if tarjeta.tomado() {
            let puesto = if hecho.is_ok() { Some(como.clone()) } else { antes };
            self.ventilador = puesto.map(|p| (p, guardia));
        } else {
            guardia.olvidar();
        }
        hecho.map_err(Fallo::from)
    }

    fn limite_potencia(&mut self) -> Result<LimitePotencia, Fallo> {
        let tarjeta = self.e.energia.as_mut().and_then(|e| e.tarjeta().ok()).ok_or_else(|| sin_tarjeta("el límite de consumo"))?;
        let (puesto, fabrica) = tarjeta.limite_potencia(&*self.e.regs)?;
        Ok(LimitePotencia { puesto, fabrica })
    }

    fn fijar_limite_potencia(&mut self, vatios: u32) -> Result<(), Fallo> {
        let tarjeta = self.e.energia.as_mut().and_then(|e| e.tarjeta().ok()).ok_or_else(|| sin_tarjeta("el límite de consumo"))?;
        tarjeta.fijar_limite_potencia(&*self.e.regs, vatios).map_err(Fallo::from)
    }

    fn rango_reloj(&mut self, reloj: Reloj) -> Result<(u32, u32), Fallo> {
        let tarjeta = self.e.energia.as_mut().and_then(|e| e.tarjeta().ok()).ok_or_else(|| sin_tarjeta("poner topes a los relojes"))?;
        tarjeta.rango_reloj(&*self.e.regs, reloj).map_err(Fallo::from)
    }

    fn fijar_reloj(&mut self, reloj: Reloj, minimo: u32, maximo: u32) -> Result<(), Fallo> {
        let tarjeta = self.e.energia.as_mut().and_then(|e| e.tarjeta().ok()).ok_or_else(|| sin_tarjeta("poner topes a los relojes"))?;
        tarjeta.fijar_reloj(&*self.e.regs, reloj, minimo, maximo).map_err(Fallo::from)
    }

    fn medidas(&mut self) -> Medidas {
        let Some(m) = self.e.motores.as_ref().and_then(Motores::renoir) else {
            let Some(energia) = &self.e.energia else { return Medidas::default() };
            return energia.medir(&*self.e.regs, &self.e.memorias).unwrap_or_else(|f| {
                self.diario.anotar(format!("no se pudo medir la gráfica: {}", f));
                Medidas::default()
            });
        };
        let v = match m.medir() {
            Ok(v) => v,
            Err(f) => {
                self.diario.anotar(format!("no se pudo medir la gráfica: {}", f));
                return Medidas::default();
            }
        };
        // Vienen en centésimas de grado, MHz y centésimas de por ciento.
        let grados = |n: &str, c: u32| (String::from(n), c.saturating_mul(10).min(i32::MAX as u32) as i32);
        let reloj = |n: &str, mhz: u32| (String::from(n), mhz.saturating_mul(1000));
        Medidas {
            temperaturas: alloc::vec![grados("gráfica", v.temperatura_grafica), grados("procesador", v.temperatura_soc)],
            relojes: alloc::vec![reloj("gráficos", v.grafico_mhz), reloj("memoria", v.memoria_mhz), reloj("pantalla", v.pantalla_mhz)],
            ventiladores: Vec::new(),
            potencia_mw: Some(v.soc_mw),
            uso: alloc::vec![(String::from("gráficos"), v.actividad / 10)],
        }
    }

    fn probar(&mut self, parte: Parte) -> Vec<Comprobacion> {
        let sin = |parte: &str, que: &str| comprobaciones(parte, alloc::vec![(String::from("disponibilidad"), Err(falta(que)))]);
        let hechas = match parte {
            Parte::Bios => comprobaciones("atom", crate::atom::probar(&self.e.bios)),
            Parte::Pantalla => self.probar_pantalla(),
            Parte::Motores => match &self.e.motores {
                Some(m) => comprobaciones("gpu", m.probar(&self.e.memorias, &self.motor_recuperado)),
                None => sin("gpu", "el motor gráfico"),
            },
            Parte::Aceleracion => match &self.e.motores {
                Some(m) => {
                    let rescatar = || {
                        let hecho: Vec<String> =
                            [Motor::Graficos, Motor::Computo, Motor::Copias].into_iter().filter_map(|x| m.recuperar_si_quedo(x)).collect();
                        self.motor_recuperado.set(self.motor_recuperado.get() || !hecho.is_empty());
                        (!hecho.is_empty()).then(|| hecho.join("\n"))
                    };
                    comprobaciones("aceleración", aceleracion::probar(m, &self.e.memorias, &rescatar))
                }
                None => sin("aceleración", "el motor gráfico"),
            },
            Parte::Dibujo => match (self.e.dibujo.as_mut(), self.e.motores.as_ref()) {
                (Some(d), Some(m)) => {
                    let g = Vigilada { gpu: m, recuperado: &self.motor_recuperado };
                    comprobaciones("dibujo", dibujo::probar(d, &g, &self.e.memorias))
                }
                _ => sin("dibujo", "el dibujo"),
            },
        };
        // Las comprobaciones de los motores pueden haber recuperado alguno.
        self.tras_recuperar();
        hechas
    }
}
