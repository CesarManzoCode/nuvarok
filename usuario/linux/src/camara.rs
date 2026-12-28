//! `/dev/video*`: las cámaras para los programas de Linux, por V4L2. Cada
//! apertura es una conexión propia con el servicio `camara`, a nombre del
//! programa («linux:…»): valen sus permisos. Captura por `mmap`. Declaración:
//! `docs/declaraciones/linux-pantalla.md`.

mod v4l2;

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::any::Any;
use core::sync::atomic::{AtomicU32, Ordering};

use biblioteca as nv;
use camara::cliente::{Cliente, Flujo, Rechazo, Suceso as Aviso};
use controlador::familias::camara::{Control, Formato, InfoCamara, InfoControl, Intervalos, Pedido, TipoControl};
use entorno::sesion;
use nv::interfaz::PLAZO_INFINITO;
use nv::sinc::{Mutex, Una};
use nv::tiempo::{Duracion, Instante};
use nv::{Canal, Error, Memoria, eprintln};

use crate::archivo::{Archivo, Estado, Mapeable, modo, numero_aparato, o};
use crate::archivos::virtuales::{self, Aparato};
use crate::contexto::contexto;
use crate::errno::{Errno, Res};
use crate::espera::{Cola, esperar, ev};
use crate::hilo::Hilo;
use crate::usuario;

/// El mayor de los aparatos de video.
const MAYOR: u32 = 81;
const BUFERES_MAXIMOS: u32 = 16;
/// Lo que ocupan como mucho los búferes de una apertura.
const MEMORIA_MAXIMA: u64 = 256 << 20;
/// Lo que se espera a que el dueño conteste si un programa puede.
const PLAZO_PERMISO: Duracion = Duracion::desde_s(30);

/// La conexión delegada desde la que se abren las de cada programa.
static BASE: Una<Cliente> = Una::new();

fn errno(r: Rechazo) -> Errno {
    let e = match r.error {
        Error::SinDerechos | Error::DebeEsperar => Errno::EACCES,
        Error::Ocupado => Errno::EBUSY,
        Error::NoEncontrado => Errno::ENODEV,
        Error::NoSoportado | Error::ArgumentoInvalido => Errno::EINVAL,
        _ => Errno::EIO,
    };
    eprintln!("linux: cámara: {}", r.texto);
    e
}

/// Pide al servicio su conexión, registra un nodo por cámara y sigue atento a
/// las que se enchufen. En un hilo: el servicio puede estar arrancando.
pub fn arrancar() {
    let hecho = nv::hilo::crear(
        "camaras",
        64 * 1024,
        Box::new(|| {
            if let Err(texto) = vigilar() {
                eprintln!("linux: cámaras: {}", texto);
            }
            0
        }),
    );
    match hecho {
        Ok(h) => h.desprender(),
        Err(e) => eprintln!("linux: cámaras: no se pudo crear el hilo: {}", e.nombre()),
    }
}

fn vigilar() -> Result<(), String> {
    let canal = contexto().sesion.tomar().sistema.canal(sesion::CAMARA);
    let canal = canal.map_err(|f| format!("el servicio no se alcanza: {}", f))?;
    let _ = BASE.iniciar(Cliente::nuevo(canal));
    let base = BASE.obtener().ok_or_else(|| String::from("la conexión no quedó"))?;
    let sucesos = base.suscribir().map_err(|r| r.texto)?;
    let mut registrados = 0u32;
    loop {
        let cuantas = base.camaras().map_err(|r| r.texto)?.len().min(64) as u32;
        // El nodo `i` es la cámara que esté en el lugar `i` al abrirlo.
        for i in registrados..cuantas {
            virtuales::registrar(Aparato {
                ruta: format!("video{}", i),
                modo: modo::CARACTERES | 0o666,
                grupo: 0,
                mayor: MAYOR,
                menor: i,
                abrir: Box::new(move |h, banderas| Ok(Video::abrir(i, h, banderas)? as Arc<dyn Archivo>)),
            });
        }
        registrados = registrados.max(cuantas);
        loop {
            match sucesos.esperar(PLAZO_INFINITO).map_err(|r| r.texto)? {
                Aviso::Cambio => break,
                _ => continue,
            }
        }
    }
}

/// Un cuadro copiado a un búfer del programa.
struct Listo {
    indice: u32,
    bytes: u32,
    marca_ns: i64,
    secuencia: u32,
    defectuoso: bool,
}

struct Interior {
    pedido: Pedido,
    /// Los búferes del programa, seguidos en un solo objeto de memoria.
    memoria: Option<Arc<Memoria>>,
    buferes: u32,
    cada_uno: u64,
    /// Los que el programa puso a llenar y los ya llenos.
    entrada: VecDeque<u32>,
    salida: VecDeque<Listo>,
    /// El flujo del servicio mientras captura.
    flujo: Option<u32>,
    /// Cambia al empezar y al parar: el hilo de antes termina.
    vuelta: u64,
    fallo: bool,
}

pub struct Video {
    /// Quién es, para el hilo de captura.
    yo: Weak<Video>,
    cliente: Arc<Cliente>,
    indice: u32,
    camara: u32,
    info: InfoCamara,
    interior: Mutex<Interior>,
    cola: Cola,
    banderas: AtomicU32,
}

fn poner(b: &mut [u8], en: usize, v: u32) {
    if let Some(d) = b.get_mut(en..en + 4) {
        d.copy_from_slice(&v.to_le_bytes());
    }
}

fn poner64(b: &mut [u8], en: usize, v: u64) {
    if let Some(d) = b.get_mut(en..en + 8) {
        d.copy_from_slice(&v.to_le_bytes());
    }
}

fn leer32(b: &[u8], en: usize) -> u32 {
    b.get(en..en + 4).and_then(|s| s.try_into().ok()).map_or(0, u32::from_le_bytes)
}

/// Texto de C terminado en 0.
fn poner_texto(b: &mut [u8], en: usize, largo: usize, texto: &str) {
    if let Some(d) = b.get_mut(en..en + largo) {
        d.fill(0);
        let n = texto.len().min(largo - 1);
        d[..n].copy_from_slice(&texto.as_bytes()[..n]);
    }
}

/// Un intervalo en unidades de 100 ns como fracción de segundo.
fn fraccion(intervalo: u32) -> (u32, u32) {
    let por_segundo = 10_000_000u32;
    let i = intervalo.max(1);
    // 333333 es 1/30.
    let cuadros = (por_segundo + i / 2) / i;
    if cuadros != 0 && (cuadros * i).abs_diff(por_segundo) <= por_segundo / 1000 {
        return (1, cuadros);
    }
    let (mut a, mut b) = (i, por_segundo);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    (i / a, por_segundo / a)
}

/// Bytes que puede medir un cuadro.
fn medida(p: &Pedido) -> u64 {
    p.formato
        .largo(p.ancho, p.alto, 0)
        .map_or_else(|| u64::from(p.ancho) * u64::from(p.alto) * 2, |n| n as u64)
}

impl Video {
    fn abrir(indice: u32, h: &Hilo, banderas: u32) -> Res<Arc<Video>> {
        let base = BASE.obtener().ok_or(Errno::ENODEV)?;
        let ejecutable = h.proceso.ejecutable.tomar().clone();
        // El nombre cabe junto con el «linux:» que le pone el servicio.
        let nombre: String = ejecutable.rsplit('/').next().unwrap_or_default().chars().filter(|c| !c.is_control()).take(14).collect();
        let cliente = Cliente::nuevo(base.conectar(&nombre).map_err(errno)?);
        let (camara, info) = cliente.camaras().map_err(errno)?.into_iter().nth(indice as usize).ok_or(Errno::ENODEV)?;
        // De entrada YUY2 hasta 640×480, que es lo que todo programa lee.
        let modo = info
            .modos
            .iter()
            .filter(|m| v4l2::codigo(m.formato).is_some())
            .min_by_key(|m| {
                let cabe = m.ancho <= 640 && m.alto <= 480;
                let area = u64::from(m.ancho) * u64::from(m.alto);
                (m.formato != Formato::Yuy2, !cabe, if cabe { u64::MAX - area } else { area })
            })
            .ok_or(Errno::ENODEV)?;
        let pedido =
            Pedido { formato: modo.formato, ancho: modo.ancho, alto: modo.alto, intervalo: modo.intervalos.elegir(333_333) };
        Ok(Arc::new_cyclic(|yo| Video {
            yo: yo.clone(),
            cliente: Arc::new(cliente),
            indice,
            camara,
            info,
            interior: Mutex::new(Interior {
                pedido,
                memoria: None,
                buferes: 0,
                cada_uno: 0,
                entrada: VecDeque::new(),
                salida: VecDeque::new(),
                flujo: None,
                vuelta: 0,
                fallo: false,
            }),
            cola: Cola::nueva(),
            banderas: AtomicU32::new(banderas),
        }))
    }

    /// Los formatos que se nombran, sin repetir.
    fn formatos(&self) -> Vec<(u32, Formato)> {
        let mut l: Vec<(u32, Formato)> = Vec::new();
        for m in &self.info.modos {
            if let Some(c) = v4l2::codigo(m.formato)
                && !l.iter().any(|x| x.0 == c)
            {
                l.push((c, m.formato));
            }
        }
        l
    }

    /// Los tamaños de un formato, sin repetir.
    fn tamanos(&self, formato: Formato) -> Vec<(u32, u32)> {
        let mut l = Vec::new();
        for m in self.info.modos.iter().filter(|m| m.formato == formato) {
            if !l.contains(&(m.ancho, m.alto)) {
                l.push((m.ancho, m.alto));
            }
        }
        l
    }

    fn intervalos(&self, formato: Formato, ancho: u32, alto: u32) -> Option<&Intervalos> {
        self.info.modos.iter().find(|m| (m.formato, m.ancho, m.alto) == (formato, ancho, alto)).map(|m| &m.intervalos)
    }

    /// Lo más parecido a lo pedido que la cámara da.
    fn elegir(&self, codigo: u32, ancho: u32, alto: u32, actual: &Pedido) -> Pedido {
        let formato = self.formatos().into_iter().find(|f| f.0 == codigo).map_or(actual.formato, |f| f.1);
        let (ancho, alto) = self
            .tamanos(formato)
            .into_iter()
            .min_by_key(|&(w, h)| u64::from(w.abs_diff(ancho)) + u64::from(h.abs_diff(alto)))
            .unwrap_or((actual.ancho, actual.alto));
        let intervalo = self.intervalos(formato, ancho, alto).map_or(0, |i| i.elegir(actual.intervalo));
        Pedido { formato, ancho, alto, intervalo }
    }

    fn formato(&self, orden: u32, argumento: u64) -> Res {
        let mut b: [u8; 208] = usuario::leer(argumento)?;
        if leer32(&b, 0) != v4l2::CAPTURA {
            return Err(Errno::EINVAL);
        }
        let mut i = self.interior.tomar();
        let p = if orden == v4l2::G_FMT {
            i.pedido
        } else {
            let p = self.elegir(leer32(&b, 16), leer32(&b, 8), leer32(&b, 12), &i.pedido);
            if orden == v4l2::S_FMT {
                if i.memoria.is_some() && p != i.pedido {
                    return Err(Errno::EBUSY);
                }
                i.pedido = p;
            }
            p
        };
        b[4..].fill(0);
        let color = if p.formato == Formato::Mjpeg { v4l2::COLOR_JPEG } else { v4l2::COLOR_SRGB };
        for (en, v) in [
            (8, p.ancho),
            (12, p.alto),
            (16, v4l2::codigo(p.formato).unwrap_or(0)),
            (20, v4l2::SIN_ENTRELAZAR),
            (24, p.formato.linea(p.ancho).unwrap_or(0) as u32),
            (28, medida(&p).min(u64::from(u32::MAX)) as u32),
            (32, color),
        ] {
            poner(&mut b, en, v);
        }
        usuario::escribir(argumento, &b)?;
        Ok(0)
    }

    fn parametros(&self, orden: u32, argumento: u64) -> Res {
        let mut b: [u8; 204] = usuario::leer(argumento)?;
        if leer32(&b, 0) != v4l2::CAPTURA {
            return Err(Errno::EINVAL);
        }
        let mut i = self.interior.tomar();
        if orden == v4l2::S_PARM {
            let (num, den) = (u64::from(leer32(&b, 12)), u64::from(leer32(&b, 16)));
            let pedido = if den == 0 { 0 } else { (num * 10_000_000 / den).min(u64::from(u32::MAX)) as u32 };
            let p = i.pedido;
            if let Some(x) = self.intervalos(p.formato, p.ancho, p.alto) {
                i.pedido.intervalo = x.elegir(pedido);
            }
        }
        let (num, den) = fraccion(i.pedido.intervalo);
        b[4..].fill(0);
        for (en, v) in [(4, v4l2::CAP_TIEMPO_POR_CUADRO), (12, num), (16, den), (24, i.buferes)] {
            poner(&mut b, en, v);
        }
        usuario::escribir(argumento, &b)?;
        Ok(0)
    }

    fn pedir_buferes(&self, argumento: u64) -> Res {
        let mut b: [u8; 20] = usuario::leer(argumento)?;
        let (cuantos, tipo, clase) = (leer32(&b, 0), leer32(&b, 4), leer32(&b, 8));
        if tipo != v4l2::CAPTURA || clase != v4l2::MMAP {
            return Err(Errno::EINVAL);
        }
        let mut i = self.interior.tomar();
        if i.flujo.is_some() {
            return Err(Errno::EBUSY);
        }
        (i.memoria, i.buferes, i.cada_uno) = (None, 0, 0);
        i.entrada.clear();
        i.salida.clear();
        let cuantos = if cuantos == 0 { 0 } else { cuantos.clamp(2, BUFERES_MAXIMOS) };
        if cuantos != 0 {
            let cada_uno = medida(&i.pedido).max(1).next_multiple_of(4096);
            let total = cada_uno.saturating_mul(u64::from(cuantos));
            if total > MEMORIA_MAXIMA {
                return Err(Errno::ENOMEM);
            }
            i.memoria = Some(Arc::new(Memoria::crear(total)?));
            (i.buferes, i.cada_uno) = (cuantos, cada_uno);
        }
        poner(&mut b, 0, cuantos);
        // Admite `mmap`.
        poner(&mut b, 12, 1);
        usuario::escribir(argumento, &b)?;
        Ok(0)
    }

    /// Un `struct v4l2_buffer` del búfer `indice`.
    fn describir(i: &Interior, indice: u32, banderas: u32, listo: Option<&Listo>) -> [u8; 88] {
        let mut b = [0u8; 88];
        let marca = listo.map_or(0, |l| l.marca_ns.max(0) as u64);
        for (en, v) in [
            (0, indice),
            (4, v4l2::CAPTURA),
            (8, listo.map_or(0, |l| l.bytes)),
            (12, banderas | v4l2::BUF_MAPEADO | v4l2::BUF_MARCA_MONOTONICA),
            (16, v4l2::SIN_ENTRELAZAR),
            (56, listo.map_or(0, |l| l.secuencia)),
            (60, v4l2::MMAP),
            // El desplazamiento con que se pide a `mmap`.
            (64, (u64::from(indice) * i.cada_uno) as u32),
            (72, medida(&i.pedido).min(u64::from(u32::MAX)) as u32),
        ] {
            poner(&mut b, en, v);
        }
        poner64(&mut b, 24, marca / 1_000_000_000);
        poner64(&mut b, 32, marca % 1_000_000_000 / 1000);
        b
    }

    fn bufer(&self, h: &Hilo, orden: u32, argumento: u64) -> Res {
        let mut b: [u8; 88] = usuario::leer(argumento)?;
        let (indice, tipo, clase) = (leer32(&b, 0), leer32(&b, 4), leer32(&b, 60));
        if tipo != v4l2::CAPTURA {
            return Err(Errno::EINVAL);
        }
        if orden == v4l2::DQBUF {
            if clase != v4l2::MMAP {
                return Err(Errno::EINVAL);
            }
            let sacar = || {
                let mut i = self.interior.tomar();
                if let Some(l) = i.salida.pop_front() {
                    let banderas = if l.defectuoso { v4l2::BUF_HECHO | v4l2::BUF_ERROR } else { v4l2::BUF_HECHO };
                    return Some(Ok(Video::describir(&i, l.indice, banderas, Some(&l))));
                }
                if i.fallo {
                    return Some(Err(Errno::EIO));
                }
                i.flujo.is_none().then_some(Err(Errno::EINVAL))
            };
            b = if self.banderas.load(Ordering::Relaxed) & o::SIN_ESPERAR != 0 {
                sacar().unwrap_or(Err(Errno::EAGAIN))?
            } else {
                esperar(h, &[(&self.cola, ev::ENTRADA)], None, sacar)?
            };
        } else {
            let mut i = self.interior.tomar();
            if indice >= i.buferes {
                return Err(Errno::EINVAL);
            }
            let en_cola = i.entrada.contains(&indice);
            if orden == v4l2::QBUF {
                if clase != v4l2::MMAP || en_cola || i.salida.iter().any(|l| l.indice == indice) {
                    return Err(Errno::EINVAL);
                }
                i.entrada.push_back(indice);
                b = Video::describir(&i, indice, v4l2::BUF_EN_COLA, None);
            } else {
                b = Video::describir(&i, indice, if en_cola { v4l2::BUF_EN_COLA } else { 0 }, None);
            }
        }
        usuario::escribir(argumento, &b)?;
        Ok(0)
    }

    /// `VIDIOC_STREAMON`: abre el flujo en el servicio y arranca el hilo que
    /// copia sus cuadros.
    fn empezar(&self, h: &Hilo) -> Res {
        let (pedido, vuelta) = {
            let mut i = self.interior.tomar();
            if i.flujo.is_some() {
                return Ok(0);
            }
            if i.memoria.is_none() {
                return Err(Errno::EINVAL);
            }
            i.fallo = false;
            i.vuelta = i.vuelta.wrapping_add(1);
            (i.pedido, i.vuelta)
        };
        let limite = Instante::ahora().mas(PLAZO_PERMISO);
        // Se vuelve a intentar mientras el dueño no conteste.
        let flujo = loop {
            match self.cliente.abrir(self.camara, &pedido, 4) {
                Ok(f) => break f,
                Err(r) if r.error == Error::DebeEsperar && !limite.vencido() => {
                    if h.debe_morir() || h.senal_por_atender() {
                        return Err(Errno::EINTR);
                    }
                    nv::hilo::dormir_ns(300_000_000);
                }
                Err(r) => return Err(errno(r)),
            }
        };
        let id = flujo.id;
        if let Err(r) = self.cliente.empezar(id) {
            let _ = self.cliente.cerrar(id);
            return Err(errno(r));
        }
        self.interior.tomar().flujo = Some(id);
        let (video, cliente) = (self.yo.clone(), self.cliente.clone());
        let hecho = nv::hilo::crear(
            "captura",
            64 * 1024,
            Box::new(move || {
                copiar(&video, &cliente, flujo, vuelta);
                0
            }),
        );
        match hecho {
            Ok(x) => {
                x.desprender();
                Ok(0)
            }
            Err(e) => {
                self.parar();
                Err(e.into())
            }
        }
    }

    fn parar(&self) {
        let flujo = {
            let mut i = self.interior.tomar();
            i.vuelta = i.vuelta.wrapping_add(1);
            i.entrada.clear();
            i.salida.clear();
            i.fallo = false;
            i.flujo.take()
        };
        if let Some(id) = flujo
            && let Err(r) = self.cliente.cerrar(id)
        {
            eprintln!("linux: cámara: al parar: {}", r.texto);
        }
        self.cola.despertar(ev::ENTRADA | ev::ENTRADA_NORMAL);
    }

    fn leer_controles(&self) -> Res<Vec<(u32, InfoControl)>> {
        let mut l: Vec<(u32, InfoControl)> = self
            .cliente
            .controles(self.camara)
            .map_err(errno)?
            .into_iter()
            .filter_map(|c| v4l2::CONTROLES.iter().find(|x| x.0 == c.control).map(|x| (x.1, c)))
            .collect();
        l.sort_by_key(|x| x.0);
        Ok(l)
    }

    /// El control que nombra un identificador; con `SIGUIENTE`, el primero mayor.
    fn buscar_control(&self, id: u32) -> Res<(u32, InfoControl)> {
        let lista = self.leer_controles()?;
        let cual = id & !v4l2::SIGUIENTE;
        lista
            .into_iter()
            .find(|x| if id & v4l2::SIGUIENTE != 0 { x.0 > cual } else { x.0 == cual })
            .ok_or(Errno::EINVAL)
    }

    /// Tipo, mínimo, máximo, paso y valor de fábrica, como los ve V4L2.
    fn forma(c: &InfoControl) -> (u32, i64, i64, i64, i64) {
        match c.control {
            Control::ModoExposicion => {
                let indices = v4l2::EXPOSICION.iter().filter(|e| c.opciones.is_empty() || c.opciones.contains(&e.1)).map(|e| e.0);
                let (minimo, maximo) = (indices.clone().min().unwrap_or(0), indices.max().unwrap_or(1));
                let defecto = v4l2::EXPOSICION.iter().find(|e| e.1 == c.defecto).map_or(minimo, |e| e.0);
                (v4l2::TIPO_MENU, minimo, maximo, 1, defecto)
            }
            Control::FrecuenciaRed => (v4l2::TIPO_MENU, c.minimo, c.maximo, 1, c.defecto),
            _ => {
                let tipo = if c.tipo == TipoControl::Logico { v4l2::TIPO_LOGICO } else { v4l2::TIPO_ENTERO };
                (tipo, c.minimo, c.maximo, c.paso.max(1), c.defecto)
            }
        }
    }

    fn consultar_control(&self, orden: u32, argumento: u64) -> Res {
        let id: u32 = usuario::leer(argumento)?;
        let (id, c) = self.buscar_control(id)?;
        let (tipo, minimo, maximo, paso, defecto) = Video::forma(&c);
        let banderas = if c.solo_lectura { v4l2::SOLO_LECTURA } else { 0 };
        let mut b = [0u8; 232];
        poner(&mut b, 0, id);
        poner(&mut b, 4, tipo);
        poner_texto(&mut b, 8, 32, c.control.nombre());
        if orden == v4l2::QUERYCTRL {
            for (en, v) in [(40, minimo), (44, maximo), (48, paso), (52, defecto)] {
                poner(&mut b, en, v as u32);
            }
            poner(&mut b, 56, banderas);
            let corto: [u8; 68] = core::array::from_fn(|i| b[i]);
            usuario::escribir(argumento, &corto)?;
        } else {
            for (en, v) in [(40, minimo), (48, maximo), (56, paso), (64, defecto)] {
                poner64(&mut b, en, v as u64);
            }
            // Un elemento de 4 bytes.
            for (en, v) in [(72, banderas), (76, 4), (80, 1)] {
                poner(&mut b, en, v);
            }
            usuario::escribir(argumento, &b)?;
        }
        Ok(0)
    }

    fn menu(&self, argumento: u64) -> Res {
        let mut b: [u8; 44] = usuario::leer(argumento)?;
        let (id, indice) = (leer32(&b, 0), i64::from(leer32(&b, 4)));
        let (_, c) = self.buscar_control(id & !v4l2::SIGUIENTE)?;
        let texto = match c.control {
            Control::ModoExposicion => v4l2::EXPOSICION
                .iter()
                .find(|e| e.0 == indice && (c.opciones.is_empty() || c.opciones.contains(&e.1)))
                .map(|e| String::from(e.2)),
            Control::FrecuenciaRed if (c.minimo..=c.maximo).contains(&indice) => {
                v4l2::FRECUENCIAS.get(indice as usize).map(|t| String::from(*t))
            }
            _ => None,
        }
        .ok_or(Errno::EINVAL)?;
        poner_texto(&mut b, 8, 32, &texto);
        usuario::escribir(argumento, &b)?;
        Ok(0)
    }

    fn valor(&self, id: u32) -> Res<i64> {
        let (_, c) = self.buscar_control(id)?;
        let v = self.cliente.leer_control(self.camara, c.control).map_err(errno)?;
        Ok(match c.control {
            Control::ModoExposicion => v4l2::EXPOSICION.iter().find(|e| e.1 == v).map_or(0, |e| e.0),
            _ => v,
        })
    }

    fn fijar(&self, id: u32, valor: i64) -> Res<()> {
        let (_, c) = self.buscar_control(id)?;
        let valor = match c.control {
            Control::ModoExposicion => v4l2::EXPOSICION.iter().find(|e| e.0 == valor).ok_or(Errno::ERANGE)?.1,
            _ => valor,
        };
        self.cliente.fijar_control(self.camara, c.control, valor).map_err(errno)
    }

    fn simple(&self, orden: u32, argumento: u64) -> Res {
        let mut b: [u8; 8] = usuario::leer(argumento)?;
        let id = leer32(&b, 0);
        if id & v4l2::SIGUIENTE != 0 {
            return Err(Errno::EINVAL);
        }
        if orden == v4l2::S_CTRL {
            self.fijar(id, i64::from(leer32(&b, 4) as i32))?;
        } else {
            poner(&mut b, 4, self.valor(id)? as u32);
            usuario::escribir(argumento, &b)?;
        }
        Ok(0)
    }

    /// `VIDIOC_{G,S,TRY}_EXT_CTRLS`: una lista de `struct v4l2_ext_control`.
    fn varios(&self, orden: u32, argumento: u64) -> Res {
        let mut b: [u8; 32] = usuario::leer(argumento)?;
        let cuantos = leer32(&b, 4).min(64);
        let lista = b.get(24..32).and_then(|s| s.try_into().ok()).map_or(0, u64::from_le_bytes);
        for n in 0..cuantos {
            let en = lista.checked_add(u64::from(n) * 20).ok_or(Errno::EFAULT)?;
            let mut c: [u8; 20] = usuario::leer(en)?;
            let id = leer32(&c, 0);
            let hecho = match orden {
                v4l2::G_EXT_CTRLS => self.valor(id).and_then(|v| {
                    poner64(&mut c, 12, v as u64);
                    usuario::escribir(en, &c)
                }),
                v4l2::S_EXT_CTRLS => self.fijar(id, i64::from(leer32(&c, 12) as i32)),
                _ => self.buscar_control(id).map(|_| ()),
            };
            if let Err(e) = hecho {
                poner(&mut b, 8, n);
                usuario::escribir(argumento, &b)?;
                return Err(e);
            }
        }
        Ok(0)
    }

    fn enumerar(&self, orden: u32, argumento: u64) -> Res {
        match orden {
            v4l2::ENUM_FMT => {
                let mut b: [u8; 64] = usuario::leer(argumento)?;
                if leer32(&b, 4) != v4l2::CAPTURA {
                    return Err(Errno::EINVAL);
                }
                let (codigo, f) = *self.formatos().get(leer32(&b, 0) as usize).ok_or(Errno::EINVAL)?;
                poner(&mut b, 8, if f.comprimido() { v4l2::FORMATO_COMPRIMIDO } else { 0 });
                poner_texto(&mut b, 12, 32, &f.nombre());
                poner(&mut b, 44, codigo);
                usuario::escribir(argumento, &b)?;
            }
            v4l2::ENUM_FRAMESIZES => {
                let mut b: [u8; 44] = usuario::leer(argumento)?;
                let f = self.formatos().into_iter().find(|f| f.0 == leer32(&b, 4)).ok_or(Errno::EINVAL)?.1;
                let (w, h) = *self.tamanos(f).get(leer32(&b, 0) as usize).ok_or(Errno::EINVAL)?;
                // Un tamaño suelto.
                for (en, v) in [(8, 1), (12, w), (16, h)] {
                    poner(&mut b, en, v);
                }
                usuario::escribir(argumento, &b)?;
            }
            _ => {
                let mut b: [u8; 52] = usuario::leer(argumento)?;
                let f = self.formatos().into_iter().find(|f| f.0 == leer32(&b, 4)).ok_or(Errno::EINVAL)?.1;
                let intervalos = self.intervalos(f, leer32(&b, 8), leer32(&b, 12)).ok_or(Errno::EINVAL)?;
                let indice = leer32(&b, 0) as usize;
                match intervalos {
                    Intervalos::Lista(l) => {
                        let (num, den) = fraccion(*l.get(indice).ok_or(Errno::EINVAL)?);
                        for (en, v) in [(16, 1), (20, num), (24, den)] {
                            poner(&mut b, en, v);
                        }
                    }
                    &Intervalos::Continuo { minimo, maximo, paso } => {
                        if indice != 0 {
                            return Err(Errno::EINVAL);
                        }
                        // Por pasos: mínimo, máximo y paso.
                        poner(&mut b, 16, 3);
                        for (n, i) in [minimo, maximo, paso.max(1)].into_iter().enumerate() {
                            let (num, den) = fraccion(i);
                            poner(&mut b, 20 + n * 8, num);
                            poner(&mut b, 24 + n * 8, den);
                        }
                    }
                }
                usuario::escribir(argumento, &b)?;
            }
        }
        Ok(0)
    }
}

/// Copia cada cuadro del servicio al siguiente búfer que el programa puso.
fn copiar(video: &Weak<Video>, cliente: &Cliente, flujo: Flujo, vuelta: u64) {
    let mut bytes = Vec::new();
    loop {
        let suceso = flujo.sucesos.esperar(Instante::ahora().mas(Duracion::desde_ms(100)).plazo());
        // Sin quien lo tenga abierto, se cierra el flujo.
        let Some(v) = video.upgrade() else {
            let _ = cliente.cerrar(flujo.id);
            return;
        };
        if v.interior.tomar().vuelta != vuelta {
            return;
        }
        let fallo = match suceso {
            Ok(Aviso::Cuadro { indice, largo, marca_ns, secuencia, defectuoso, .. }) => {
                if let Some(origen) = flujo.buferes.get(indice as usize) {
                    bytes.resize(largo.min(origen.largo()), 0);
                    origen.leer(&mut bytes);
                    let mut i = v.interior.tomar();
                    if let (Some(memoria), Some(&destino)) = (i.memoria.clone(), i.entrada.front()) {
                        let cabe = (bytes.len() as u64).min(i.cada_uno) as usize;
                        let escrito = memoria.escribir(u64::from(destino) * i.cada_uno, &bytes[..cabe]);
                        i.entrada.pop_front();
                        i.salida.push_back(Listo {
                            indice: destino,
                            bytes: cabe as u32,
                            marca_ns,
                            secuencia,
                            defectuoso: defectuoso || escrito.is_err() || cabe < bytes.len(),
                        });
                        drop(i);
                        v.cola.despertar(ev::ENTRADA | ev::ENTRADA_NORMAL);
                    }
                }
                cliente.devolver(flujo.id, indice).err().map(|r| r.texto)
            }
            Ok(Aviso::Fallo { texto, .. }) => Some(texto),
            Ok(_) => None,
            Err(r) if r.error == Error::PlazoVencido => None,
            Err(r) => Some(r.texto),
        };
        if let Some(texto) = fallo {
            eprintln!("linux: cámara: se detuvo la captura: {}", texto);
            v.interior.tomar().fallo = true;
            v.cola.despertar(ev::ENTRADA | ev::ENTRADA_NORMAL | ev::ERROR);
            return;
        }
    }
}

impl Archivo for Video {
    fn control(&self, h: &Hilo, orden: u32, argumento: u64) -> Res {
        match orden {
            v4l2::QUERYCAP => {
                let mut b = [0u8; 104];
                poner_texto(&mut b, 0, 16, "nuvarok");
                poner_texto(&mut b, 16, 32, &self.info.nombre);
                poner_texto(&mut b, 48, 32, &format!("platform:nuvarok-camara{}", self.indice));
                let caps = v4l2::CAP_CAPTURA | v4l2::CAP_FLUJO;
                for (en, v) in [(80, 0x0006_0000), (84, caps | v4l2::CAP_DE_APARATO), (88, caps)] {
                    poner(&mut b, en, v);
                }
                usuario::escribir(argumento, &b)?;
                Ok(0)
            }
            v4l2::ENUM_FMT | v4l2::ENUM_FRAMESIZES | v4l2::ENUM_FRAMEINTERVALS => self.enumerar(orden, argumento),
            v4l2::G_FMT | v4l2::S_FMT | v4l2::TRY_FMT => self.formato(orden, argumento),
            v4l2::G_PARM | v4l2::S_PARM => self.parametros(orden, argumento),
            v4l2::REQBUFS => self.pedir_buferes(argumento),
            v4l2::QUERYBUF | v4l2::QBUF | v4l2::DQBUF => self.bufer(h, orden, argumento),
            v4l2::STREAMON | v4l2::STREAMOFF => {
                if usuario::leer::<u32>(argumento)? != v4l2::CAPTURA {
                    return Err(Errno::EINVAL);
                }
                if orden == v4l2::STREAMON {
                    return self.empezar(h);
                }
                self.parar();
                Ok(0)
            }
            v4l2::ENUMINPUT => {
                let mut b: [u8; 80] = usuario::leer(argumento)?;
                if leer32(&b, 0) != 0 {
                    return Err(Errno::EINVAL);
                }
                b.fill(0);
                poner_texto(&mut b, 4, 32, &self.info.nombre);
                poner(&mut b, 36, v4l2::ENTRADA_CAMARA);
                usuario::escribir(argumento, &b)?;
                Ok(0)
            }
            v4l2::G_INPUT => {
                usuario::escribir(argumento, &0u32)?;
                Ok(0)
            }
            v4l2::S_INPUT => match usuario::leer::<u32>(argumento)? {
                0 => Ok(0),
                _ => Err(Errno::EINVAL),
            },
            v4l2::G_PRIORITY => {
                usuario::escribir(argumento, &v4l2::PRIORIDAD_INTERACTIVA)?;
                Ok(0)
            }
            v4l2::S_PRIORITY => Ok(0),
            v4l2::QUERYCTRL | v4l2::QUERY_EXT_CTRL => self.consultar_control(orden, argumento),
            v4l2::QUERYMENU => self.menu(argumento),
            v4l2::G_CTRL | v4l2::S_CTRL => self.simple(orden, argumento),
            v4l2::G_EXT_CTRLS | v4l2::S_EXT_CTRLS | v4l2::TRY_EXT_CTRLS => self.varios(orden, argumento),
            _ => Err(Errno::ENOTTY),
        }
    }

    fn mapear(&self, _h: &Hilo, _escribible: bool) -> Res<Mapeable> {
        let i = self.interior.tomar();
        let memoria = i.memoria.clone().ok_or(Errno::EINVAL)?;
        Ok(Mapeable::Memoria { memoria, tamano: i.cada_uno.saturating_mul(u64::from(i.buferes)) })
    }

    fn estado(&self, _h: &Hilo) -> Res<Estado> {
        Ok(Estado {
            modo: modo::CARACTERES | 0o666,
            enlaces: 1,
            aparato_propio: numero_aparato(MAYOR, self.indice),
            tamano_bloque: 4096,
            ..Estado::default()
        })
    }

    fn listo(&self, _h: &Hilo) -> u32 {
        let i = self.interior.tomar();
        let mut e = 0;
        if !i.salida.is_empty() {
            e |= ev::ENTRADA | ev::ENTRADA_NORMAL;
        }
        if i.fallo {
            e |= ev::ERROR;
        }
        e
    }

    fn colas(&self) -> Vec<&Cola> {
        alloc::vec![&self.cola]
    }

    fn banderas(&self, nuevas: u32) {
        self.banderas.store(nuevas, Ordering::Relaxed);
    }

    fn nombre(&self) -> String {
        format!("/dev/video{}", self.indice)
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}
