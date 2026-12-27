//! La conexión con el anfitrión: los mensajes por el SynIC de la CPU 0, la
//! versión, las ofertas y retiradas de canales, los GPADL y el aviso de cada
//! canal (I-084, los datos de Hyper-V).

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering, fence};

use biblioteca as nv;
use biblioteca::manija::Interrupcion;
use biblioteca::sinc::Mutex;
use controlador::buses::acpi::{AparatoAcpi, Recurso};
use controlador::buses::vmbus::TramoMmio;
use controlador::pci::{Coherente, Dma};
use controlador::{Avisos, Causa, Con, Fallo, espera};
use nv::interfaz::{CLON_REBANADA, Cache, mapeo};

/// El SINT de los mensajes de VMBus y su ranura de mensajes y de sucesos.
const SINT: usize = 2;
const MENSAJE_DEL_CANAL: u32 = 1;
const CONEXION_MENSAJES: u32 = 1;
const CONEXION_SUCESOS: u32 = 2;
const PUBLICAR_MENSAJE: u32 = 0x005C;
const SENALAR_SUCESO: u32 = 0x005D;

const OFERTA: u32 = 1;
const RETIRADA: u32 = 2;
const PEDIR_OFERTAS: u32 = 3;
const FIN_DE_OFERTAS: u32 = 4;
pub const ABRIR: u32 = 5;
pub const ABIERTO: u32 = 6;
pub const CERRAR: u32 = 7;
const GPADL: u32 = 8;
const GPADL_SIGUE: u32 = 9;
const GPADL_CREADO: u32 = 10;
const GPADL_SOLTAR: u32 = 11;
const GPADL_SOLTADO: u32 = 12;
const LIBERAR_CANAL: u32 = 13;
const CONECTAR: u32 = 14;
const CONECTADO: u32 = 15;
const DESCONECTAR: u32 = 16;

/// Las versiones de VMBus, de la más nueva que se pide a la más vieja.
const VERSIONES: [u32; 5] = [4 << 16, 3 << 16, 2 << 16 | 4, 1 << 16 | 1, 13];
/// Hasta esta, los sucesos van por la página vieja.
const VERSION_WIN7: u32 = 1 << 16 | 1;

const PAGINAS_EN_EL_PRIMERO: usize = 26;
const PAGINAS_EN_LOS_DEMAS: usize = 28;
/// El mayor GPADL de un rango: su largo va en 16 bits.
pub const MAX_PAGINAS_DE_GPADL: usize = 8190;
const MAX_CANALES: usize = 1024;
const MAX_RESPUESTAS: usize = 64;
const PLAZO_US: u64 = 10_000_000;
const TPM_VIRTUAL: u64 = 0xFED4_0000;
const MEGA: u64 = 1 << 20;

pub type Compartido = Arc<Mutex<Bus>>;

/// Un canal que el anfitrión ofreció.
pub struct Estado {
    pub relid: u32,
    pub tipo: [u8; 16],
    pub instancia: [u8; 16],
    pub subindice: u16,
    conexion: u32,
    disparador: Option<u8>,
    pub retirado: bool,
    /// A quién avisar cuando llegue algo, mientras esté abierto.
    pub aviso: Option<(Avisos, u32)>,
}

/// Algo que cambió y todavía no se contó.
#[derive(Clone, Copy)]
pub enum Cambio {
    Nueva { instancia: [u8; 16], subindice: u16 },
    Retirada { instancia: [u8; 16], subindice: u16 },
}

struct Synic {
    mensajes: usize,
    sucesos: usize,
    vp: u32,
}

/// Una ventana de direcciones del `_CRS`.
struct Ventana {
    recurso: usize,
    base: u64,
    fin: u64,
    siguiente: u64,
}

pub struct Bus {
    pub dma: Dma,
    synic: Synic,
    /// Página de sucesos de las versiones viejas y la de las señales al anfitrión.
    avisos_viejos: Coherente,
    monitor_1: Coherente,
    monitor_2: Coherente,
    acpi: Box<dyn AparatoAcpi>,
    ventanas: Vec<Ventana>,
    /// Instancia, dirección y largo de lo ya repartido.
    tramos: Vec<([u8; 16], u64, usize)>,
    pub version: u32,
    /// Cambia en cada conexión: lo abierto antes ya no existe.
    pub generacion: u32,
    pub canales: Vec<Estado>,
    respuestas: Vec<(u32, u32, Vec<u8>)>,
    ofertas_completas: bool,
    pub cambios: Vec<Cambio>,
    siguiente_gpadl: u32,
    pub notas: Vec<String>,
}

fn palabra(d: &[u8], en: usize) -> u32 {
    d.get(en..en + 4).and_then(|b| b.try_into().ok()).map_or(0, u32::from_le_bytes)
}

fn guid(d: &[u8], en: usize) -> [u8; 16] {
    d.get(en..en + 16).and_then(|b| b.try_into().ok()).unwrap_or([0; 16])
}

fn mensaje(tipo: u32, campos: &[u32]) -> Vec<u8> {
    let mut m = Vec::with_capacity(8 + 4 * campos.len());
    m.extend_from_slice(&tipo.to_le_bytes());
    m.extend_from_slice(&0u32.to_le_bytes());
    for c in campos {
        m.extend_from_slice(&c.to_le_bytes());
    }
    m
}

impl Bus {
    pub fn nuevo(acpi: Box<dyn AparatoAcpi>) -> Result<Bus, Fallo> {
        let dominio = nv::anfitrion::dominio_directo().con("el dominio de DMA sin traducción")?;
        let dma = Dma::de(dominio, 64);
        let avisos_viejos = dma.coherente(4096)?;
        let monitor_1 = dma.coherente(4096)?;
        let monitor_2 = dma.coherente(4096)?;
        let mut ventanas = Vec::new();
        for (i, r) in acpi.recursos()?.into_iter().enumerate() {
            let Recurso::Memoria { base, largo, .. } = r else { continue };
            let mut fin = base.saturating_add(largo);
            // Debajo de 1 MiB no se usa; el TPM virtual se esquiva.
            if fin <= MEGA {
                continue;
            }
            if base < TPM_VIRTUAL && fin > TPM_VIRTUAL {
                fin = TPM_VIRTUAL;
            }
            ventanas.push(Ventana { recurso: i, base, fin, siguiente: base.max(MEGA) });
        }
        // Primero las de 32 bits.
        ventanas.sort_by_key(|v| v.base);
        Ok(Bus {
            dma,
            synic: Synic { mensajes: 0, sucesos: 0, vp: 0 },
            avisos_viejos,
            monitor_1,
            monitor_2,
            acpi,
            ventanas,
            tramos: Vec::new(),
            version: 0,
            generacion: 0,
            canales: Vec::new(),
            respuestas: Vec::new(),
            ofertas_completas: false,
            cambios: Vec::new(),
            siguiente_gpadl: 1,
            notas: Vec::new(),
        })
    }

    /// Prepara el SynIC (también al despertar) y devuelve la interrupción que hay
    /// que vincular.
    pub fn preparar_synic(&mut self) -> Result<Interrupcion, Fallo> {
        let synic = nv::anfitrion::hyperv_iniciar().con("Anfitrion (SynIC de Hyper-V)")?;
        if self.synic.mensajes == 0 {
            let lectura = mapeo::LEER | mapeo::ESCRIBIR;
            self.synic.mensajes = nv::memoria::mapear(&synic.mensajes, 0, 4096, lectura).con("EspacioMapear de los mensajes")?;
            self.synic.sucesos = nv::memoria::mapear(&synic.sucesos, 0, 4096, lectura).con("EspacioMapear de los sucesos")?;
        }
        self.synic.vp = synic.vp;
        Ok(synic.interrupcion)
    }

    pub fn vp(&self) -> u32 {
        self.synic.vp
    }

    /// Publica un mensaje; el anfitrión puede estar sin lugar un momento.
    pub fn publicar(&self, datos: &[u8]) -> Result<(), Fallo> {
        let mut entrada = [0u8; 256];
        let largo = datos.len();
        entrada.get_mut(16..16 + largo).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "un mensaje de VMBus de más de 240 bytes"))?.copy_from_slice(datos);
        entrada[0..4].copy_from_slice(&CONEXION_MENSAJES.to_le_bytes());
        entrada[8..12].copy_from_slice(&MENSAJE_DEL_CANAL.to_le_bytes());
        entrada[12..16].copy_from_slice(&(largo as u32).to_le_bytes());
        let mut pausa = 100;
        let mut estado = 0;
        for _ in 0..20 {
            estado = nv::anfitrion::hyperv_llamar(PUBLICAR_MENSAJE, &entrada[..16 + largo]).con("HvCallPostMessage")?;
            if estado == 0 {
                return Ok(());
            }
            espera::pausa_us(pausa);
            pausa = (pausa * 2).min(200_000);
        }
        Err(Fallo::nuevo(Causa::Rechazado, format!("Hyper-V no aceptó un mensaje: estado {:#x}", estado)))
    }

    /// Saca los mensajes que haya.
    pub fn drenar(&mut self) {
        if self.synic.mensajes == 0 {
            return;
        }
        let ranura = self.synic.mensajes + SINT * 256;
        for _ in 0..4096 {
            // SEGURIDAD: la ranura está en la página mapeada y alineada; la
            // escribe el anfitrión.
            let tipo = unsafe { AtomicU32::from_ptr(ranura as *mut u32) };
            let valor = tipo.load(Ordering::Acquire);
            if valor == 0 {
                break;
            }
            let mut datos = [0u8; 240];
            // SEGURIDAD: 16 + 240 = 256 bytes de la ranura.
            let (largo, banderas) = unsafe {
                core::ptr::copy_nonoverlapping((ranura + 16) as *const u8, datos.as_mut_ptr(), datos.len());
                (((ranura + 4) as *const u8).read_volatile(), (ranura + 5) as *const u8)
            };
            if valor == MENSAJE_DEL_CANAL {
                let largo = usize::from(largo).min(datos.len());
                self.atender_mensaje(datos.get(..largo).unwrap_or_default());
            }
            tipo.store(0, Ordering::Release);
            fence(Ordering::SeqCst);
            // SEGURIDAD: igual.
            if unsafe { banderas.read_volatile() } & 1 != 0
                && let Err(e) = nv::anfitrion::hyperv_fin_mensaje()
            {
                self.notas.push(format!("fin de mensaje de Hyper-V: {}", e.nombre()));
                break;
            }
        }
    }

    fn atender_mensaje(&mut self, m: &[u8]) {
        match palabra(m, 0) {
            OFERTA if m.len() >= 196 => self.ofrecido(m),
            RETIRADA if m.len() >= 12 => {
                let relid = palabra(m, 8);
                if let Some(c) = self.canales.iter_mut().find(|c| c.relid == relid && !c.retirado) {
                    c.retirado = true;
                    let cambio = Cambio::Retirada { instancia: c.instancia, subindice: c.subindice };
                    if let Some((a, n)) = &c.aviso
                        && let Err(f) = a.avisar(*n, [0; 4])
                    {
                        self.notas.push(format!("no se pudo avisar de una retirada: {}", f));
                    }
                    self.cambios.push(cambio);
                }
            }
            FIN_DE_OFERTAS => self.ofertas_completas = true,
            ABIERTO if m.len() >= 20 => self.guardar_respuesta(ABIERTO, palabra(m, 12), m),
            GPADL_CREADO if m.len() >= 20 => self.guardar_respuesta(GPADL_CREADO, palabra(m, 12), m),
            GPADL_SOLTADO if m.len() >= 12 => self.guardar_respuesta(GPADL_SOLTADO, palabra(m, 8), m),
            CONECTADO if m.len() >= 9 => self.guardar_respuesta(CONECTADO, 0, m),
            otro => self.notas.push(format!("mensaje de VMBus de tipo {} sin atender ({} bytes)", otro, m.len())),
        }
    }

    fn guardar_respuesta(&mut self, tipo: u32, id: u32, m: &[u8]) {
        if self.respuestas.len() >= MAX_RESPUESTAS {
            self.respuestas.remove(0);
        }
        self.respuestas.push((tipo, id, Vec::from(m)));
    }

    fn ofrecido(&mut self, m: &[u8]) {
        let instancia = guid(m, 24);
        let subindice = u16::from_le_bytes([m[180], m[181]]);
        let conexion = if self.version == VERSIONES[4] { CONEXION_SUCESOS } else { palabra(m, 192) };
        let disparador = (m[189] & 1 != 0).then_some(m[188]);
        let nuevo = Estado {
            relid: palabra(m, 184),
            tipo: guid(m, 8),
            instancia,
            subindice,
            conexion,
            disparador,
            retirado: false,
            aviso: None,
        };
        let cambio = Cambio::Nueva { instancia, subindice };
        let caben = self.canales.len() < MAX_CANALES;
        match self.canales.iter_mut().find(|c| c.instancia == instancia && c.subindice == subindice) {
            Some(c) => {
                // Tras dormir vuelve con otro número: no es un aparato nuevo.
                let era_retirado = c.retirado;
                (c.relid, c.conexion, c.disparador, c.retirado) = (nuevo.relid, nuevo.conexion, nuevo.disparador, false);
                if era_retirado {
                    self.cambios.push(cambio);
                }
            }
            None if caben => {
                self.canales.push(nuevo);
                self.cambios.push(cambio);
            }
            None => self.notas.push(String::from("Hyper-V ofrece más canales de los que se guardan")),
        }
    }

    pub fn canal(&self, instancia: [u8; 16], subindice: u16) -> Option<&Estado> {
        self.canales.iter().find(|c| c.instancia == instancia && c.subindice == subindice)
    }

    pub fn canal_mut(&mut self, instancia: [u8; 16], subindice: u16) -> Option<&mut Estado> {
        self.canales.iter_mut().find(|c| c.instancia == instancia && c.subindice == subindice)
    }

    /// Avisa al dueño de cada canal con algo que leer.
    pub fn sucesos(&mut self) {
        let mut relids = Vec::new();
        if self.synic.sucesos == 0 {
            return;
        }
        let (base, palabras) = if self.version <= VERSION_WIN7 {
            // SEGURIDAD: palabra de la ranura del SINT, en la página mapeada.
            let ranura = unsafe { AtomicU64::from_ptr((self.synic.sucesos + SINT * 256) as *mut u64) };
            if ranura.swap(0, Ordering::AcqRel) & 1 == 0 {
                return;
            }
            // SEGURIDAD: la primera media página, propia.
            (self.avisos_viejos.direccion() as *mut u8, 256 / 8)
        } else {
            ((self.synic.sucesos + SINT * 256) as *mut u8, 256 / 8)
        };
        for i in 0..palabras {
            // SEGURIDAD: 256 bytes a partir de `base`, alineados a 8.
            let p = unsafe { AtomicU64::from_ptr(base.cast::<u64>().add(i)) };
            let mut bits = p.swap(0, Ordering::AcqRel);
            while bits != 0 {
                relids.push((i * 64) as u32 + bits.trailing_zeros());
                bits &= bits - 1;
            }
        }
        for relid in relids {
            let Some(c) = self.canales.iter().find(|c| c.relid == relid && !c.retirado) else { continue };
            if let Some((a, n)) = &c.aviso
                && let Err(f) = a.avisar(*n, [0; 4])
            {
                self.notas.push(format!("no se pudo avisar al dueño de un canal: {}", f));
            }
        }
    }

    /// Le dice al anfitrión que hay algo en el anillo de este canal.
    pub fn senalar(&self, instancia: [u8; 16], subindice: u16) -> Result<(), Fallo> {
        let c = self.canal(instancia, subindice).ok_or_else(|| Fallo::ausente("el canal de VMBus"))?;
        let relid = c.relid as usize;
        if relid / 8 < 2048 {
            // SEGURIDAD: la segunda media página, alineada y propia.
            let p = unsafe { AtomicU64::from_ptr((self.avisos_viejos.direccion() + 2048 + relid / 64 * 8) as *mut u64) };
            p.fetch_or(1 << (relid % 64), Ordering::SeqCst);
        }
        match c.disparador {
            Some(t) if t / 32 < 4 => {
                // SEGURIDAD: el grupo de disparadores, dentro de la página.
                let p = unsafe { AtomicU32::from_ptr((self.monitor_2.direccion() + 8 + usize::from(t / 32) * 8) as *mut u32) };
                p.fetch_or(1 << (t % 32), Ordering::SeqCst);
                Ok(())
            }
            _ => {
                let mut entrada = [0u8; 8];
                entrada[..4].copy_from_slice(&c.conexion.to_le_bytes());
                match nv::anfitrion::hyperv_llamar(SENALAR_SUCESO, &entrada).con("HvCallSignalEvent")? {
                    0 => Ok(()),
                    e => Err(Fallo::nuevo(Causa::Rechazado, format!("Hyper-V no tomó la señal de un canal: {:#x}", e))),
                }
            }
        }
    }

    /// Cierra la conexión: ningún canal sigue abierto.
    pub fn desconectar(&mut self) -> Result<(), Fallo> {
        if self.version == 0 {
            return Ok(());
        }
        self.version = 0;
        self.generacion = self.generacion.wrapping_add(1);
        self.respuestas.clear();
        for c in &mut self.canales {
            c.aviso = None;
        }
        self.publicar(&mensaje(DESCONECTAR, &[]))
    }

    /// Un tramo libre de las ventanas, alineado a 1 MiB, para `instancia`.
    pub fn tramo(&mut self, instancia: [u8; 16], bytes: usize) -> Result<TramoMmio, Fallo> {
        let largo = (bytes as u64).checked_next_multiple_of(MEGA).filter(|&l| l != 0 && l <= 1 << 30);
        let largo = largo.ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("un tramo de VMBus de {} bytes", bytes)))?;
        let ya = self.tramos.iter().find(|t| t.0 == instancia && t.2 as u64 >= largo).map(|t| t.1);
        let (recurso, base, fisica) = match ya {
            Some(fisica) => {
                let v = self.ventanas.iter().find(|v| fisica >= v.base && fisica < v.fin);
                let v = v.ok_or_else(|| Fallo::ausente("la ventana del tramo de VMBus"))?;
                (v.recurso, v.base, fisica)
            }
            None => {
                let mut elegido = None;
                for v in &mut self.ventanas {
                    let inicio = v.siguiente.next_multiple_of(MEGA);
                    if inicio.checked_add(largo).is_some_and(|f| f <= v.fin) {
                        v.siguiente = inicio + largo;
                        elegido = Some((v.recurso, v.base, inicio));
                        break;
                    }
                }
                let e = elegido.ok_or_else(|| {
                    Fallo::nuevo(Causa::NoSoportado, "el _CRS del VMBus no deja un tramo de direcciones libre de ese tamaño")
                })?;
                self.tramos.push((instancia, e.2, largo as usize));
                e
            }
        };
        let ventana = self.acpi.memoria(recurso)?;
        // La memoria empieza en la página que contiene la base de la ventana.
        ventana.cache(Cache::Normal).con("MemoriaCache del tramo de VMBus")?;
        let memoria = ventana.clonar(CLON_REBANADA, fisica - (base & !0xFFF), largo).con("MemoriaClonar (rebanada del tramo)")?;
        Ok(TramoMmio { memoria, fisica, largo: largo as usize })
    }
}

/// Espera la respuesta `tipo` con `id` atendiendo lo que llegue, sin tener
/// tomado el bus mientras duerme.
pub fn esperar(bus: &Compartido, tipo: u32, id: u32, que: &str) -> Result<Vec<u8>, Fallo> {
    let mut respuesta = None;
    espera::exigir(que, PLAZO_US, || {
        let mut b = bus.tomar();
        b.drenar();
        if let Some(i) = b.respuestas.iter().position(|r| r.0 == tipo && r.1 == id) {
            respuesta = Some(b.respuestas.remove(i).2);
        }
        respuesta.is_some()
    })?;
    respuesta.ok_or_else(|| Fallo::plazo(que))
}

/// Conecta con la versión más nueva que acepte y pide las ofertas.
pub fn conectar(bus: &Compartido) -> Result<(), Fallo> {
    let mut aceptada = 0;
    for version in VERSIONES {
        {
            let mut b = bus.tomar();
            b.version = version;
            b.respuestas.clear();
            let mut m = mensaje(CONECTAR, &[version, 0]);
            for pagina in [b.avisos_viejos.bus(), b.monitor_1.bus(), b.monitor_2.bus()] {
                m.extend_from_slice(&pagina.to_le_bytes());
            }
            b.publicar(&m)?;
        }
        let r = esperar(bus, CONECTADO, 0, "la conexión con VMBus")?;
        if r.get(8).is_some_and(|&hecho| hecho != 0) {
            aceptada = version;
            break;
        }
    }
    {
        let mut b = bus.tomar();
        b.version = aceptada;
        if aceptada == 0 {
            return Err(Fallo::nuevo(Causa::NoSoportado, "Hyper-V no acepta ninguna versión de VMBus conocida"));
        }
        b.generacion = b.generacion.wrapping_add(1);
        b.ofertas_completas = false;
        b.publicar(&mensaje(PEDIR_OFERTAS, &[]))?;
    }
    espera::exigir("las ofertas de VMBus", PLAZO_US, || {
        let mut b = bus.tomar();
        b.drenar();
        b.ofertas_completas
    })
}

/// Le entrega al anfitrión las páginas `marcos` como una zona contigua suya.
pub fn crear_gpadl(bus: &Compartido, relid: u32, marcos: &[u64]) -> Result<u32, Fallo> {
    if marcos.is_empty() || marcos.len() > MAX_PAGINAS_DE_GPADL {
        return Err(Fallo::nuevo(Causa::Argumento, format!("un GPADL de {} páginas", marcos.len())));
    }
    let gpadl = {
        let mut b = bus.tomar();
        let gpadl = b.siguiente_gpadl;
        b.siguiente_gpadl = gpadl.wrapping_add(1).max(1);
        let (primero, resto) = marcos.split_at(marcos.len().min(PAGINAS_EN_EL_PRIMERO));
        let largo_del_rango = 8 + 8 * marcos.len();
        // El largo del rango (16 bits) y la cantidad de rangos (16 bits).
        let campos = [relid, gpadl, largo_del_rango as u32 | 1 << 16, (marcos.len() * 4096) as u32, 0];
        let mut m = mensaje(GPADL, &campos);
        for p in primero {
            m.extend_from_slice(&p.to_le_bytes());
        }
        b.publicar(&m)?;
        for (i, parte) in resto.chunks(PAGINAS_EN_LOS_DEMAS).enumerate() {
            let mut m = mensaje(GPADL_SIGUE, &[i as u32, gpadl]);
            for p in parte {
                m.extend_from_slice(&p.to_le_bytes());
            }
            b.publicar(&m)?;
        }
        gpadl
    };
    let r = esperar(bus, GPADL_CREADO, gpadl, "la creación de un GPADL")?;
    match palabra(&r, 16) {
        0 => Ok(gpadl),
        e => Err(Fallo::nuevo(Causa::Rechazado, format!("Hyper-V no aceptó un GPADL: {:#x}", e))),
    }
}

pub fn soltar_gpadl(bus: &Compartido, relid: u32, gpadl: u32) -> Result<(), Fallo> {
    bus.tomar().publicar(&mensaje(GPADL_SOLTAR, &[relid, gpadl]))?;
    esperar(bus, GPADL_SOLTADO, gpadl, "que Hyper-V suelte un GPADL").map(drop)
}

/// Los mensajes de abrir, cerrar y liberar un canal.
pub fn mensaje_abrir(relid: u32, gpadl: u32, vp: u32, paginas_de_envio: u32, datos: &[u8]) -> Result<Vec<u8>, Fallo> {
    if datos.len() > 120 {
        return Err(Fallo::nuevo(Causa::Argumento, "más de 120 bytes de datos al abrir un canal"));
    }
    let mut m = mensaje(ABRIR, &[relid, relid, gpadl, vp, paginas_de_envio]);
    m.extend_from_slice(datos);
    m.resize(148, 0);
    Ok(m)
}

pub fn mensaje_cerrar(relid: u32) -> Vec<u8> {
    mensaje(CERRAR, &[relid])
}

pub fn mensaje_liberar(relid: u32) -> Vec<u8> {
    mensaje(LIBERAR_CANAL, &[relid])
}
