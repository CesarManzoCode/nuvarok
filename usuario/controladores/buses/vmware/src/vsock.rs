//! El socket de VMware (vSockets sobre VMCI): paquetes de control por datagramas
//! y los datos por un par de colas en memoria compartida. Como con virtio, el
//! huésped escucha en el puerto 1024 y la conexión del anfitrión se ofrece como
//! puerto serie. Los datos del protocolo, en I-084.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering, fence};

use biblioteca::sinc::Mutex;
use biblioteca::tiempo::monotonico;
use controlador::avisos::Avisos;
use controlador::buses::acpi::AparatoAcpi;
use controlador::buses::serie::{Lineas, ModoSerie, Paridad, PuertoSerie};
use controlador::pci::{Coherente, Dma};
use controlador::{Causa, Fallo, espera};

use crate::vmci::{self, Datagrama, Vmci};

pub const PUERTO: u32 = 1024;
const CID_ANFITRION: u32 = 2;
/// El recurso de los paquetes de control de los flujos.
const CONTROL: u32 = 1;

const PEDIR: u8 = 1;
const NEGOCIAR: u8 = 2;
const OFRECER: u8 = 3;
const ENGANCHADO: u8 = 4;
const ESCRITO: u8 = 5;
const LEIDO: u8 = 6;
const CORTAR: u8 = 7;
const CERRAR: u8 = 8;
const PEDIR2: u8 = 11;
const NEGOCIAR2: u8 = 12;
/// La única variante de aviso de `REQUEST2`.
const AVISO_POR_PAQUETE: u16 = 1;
const CIERRE_COMPLETO: u64 = 3;
const SOLO_ENGANCHAR: u32 = 1;

const SUCESO_CONTEXTO: u32 = 0;
const SUCESO_PAR_SOLTO: u32 = 4;

const PAGINA: usize = 4096;
/// Lo más que se acepta por cola.
const MAX_COLA: usize = 64 * 1024;
const MIN_COLA: u64 = 128;
/// Cada cola: su página de cabecera y sus datos.
const ZONA_DE_COLA: usize = PAGINA + MAX_COLA;
/// Desplazamientos en la cabecera, después del identificador.
const COLA_ESCRITA: usize = 8;
const CABEZA_LEIDA: usize = 16;

/// La conexión en curso o ya hecha.
struct Conexion {
    par: u32,
    puerto: u32,
    cola: usize,
    /// El par de colas, ya enganchado.
    colas: Option<(u32, u32)>,
}

pub struct Enchufe {
    vmci: Vmci,
    dma: Dma,
    cid: u32,
    zonas: Option<Coherente>,
    conexion: Option<Conexion>,
    lector: Option<(Avisos, u32)>,
    conexiones: u64,
}

impl Enchufe {
    pub fn nuevo(vmci: Vmci, dma: Dma) -> Result<Enchufe, Fallo> {
        let mut e = Enchufe { vmci, dma, cid: 0, zonas: None, conexion: None, lector: None, conexiones: 0 };
        e.arrancar()?;
        Ok(e)
    }

    pub fn arrancar(&mut self) -> Result<(), Fallo> {
        self.conexion = None;
        self.cid = self.vmci.arrancar()?;
        Ok(())
    }

    pub fn detener(&mut self) -> Result<(), Fallo> {
        let r = self.cerrar();
        self.vmci.parar();
        r
    }

    pub fn conectado(&self) -> bool {
        self.conexion.as_ref().is_some_and(|c| c.colas.is_some())
    }

    fn paquete(&self, tipo: u8, par: u32, puerto: u32, dato: [u8; 16], variante: u16) -> Result<(), Fallo> {
        let mut p = [0u8; 32];
        p[0] = 1;
        p[1] = tipo;
        p[2..4].copy_from_slice(&variante.to_le_bytes());
        p[4..8].copy_from_slice(&PUERTO.to_le_bytes());
        p[8..12].copy_from_slice(&puerto.to_le_bytes());
        p[16..].copy_from_slice(&dato);
        self.vmci.mandar((par, CONTROL), (self.cid, CONTROL), &p).map(drop)
    }

    fn simple(&self, tipo: u8, valor: u64) -> Result<(), Fallo> {
        let Some(c) = &self.conexion else { return Ok(()) };
        let mut dato = [0u8; 16];
        dato[..8].copy_from_slice(&valor.to_le_bytes());
        self.paquete(tipo, c.par, c.puerto, dato, 0)
    }

    fn avisar_lector(&mut self) {
        if let Some((avisos, aviso)) = &self.lector
            && avisos.avisar(*aviso, [0; 4]).is_err()
        {
            self.lector = None;
        }
    }

    /// Suelta el par de colas. Si no se pudo, esa memoria no se vuelve a usar.
    fn soltar(&mut self) -> Result<(), Fallo> {
        let Some(c) = self.conexion.take() else { return Ok(()) };
        self.avisar_lector();
        let Some((contexto, recurso)) = c.colas else { return Ok(()) };
        let mut carga = [0u8; 8];
        carga[..4].copy_from_slice(&contexto.to_le_bytes());
        carga[4..].copy_from_slice(&recurso.to_le_bytes());
        if let Err(f) = self.vmci.hiperllamada(vmci::SOLTAR_COLAS, &carga) {
            // Se abandona a propósito: el anfitrión puede seguir escribiendo.
            core::mem::forget(self.zonas.take());
            return Err(f);
        }
        Ok(())
    }

    fn cerrar(&mut self) -> Result<(), Fallo> {
        if !self.conectado() {
            self.conexion = None;
            return Ok(());
        }
        let cierre = self.simple(CERRAR, CIERRE_COMPLETO).and_then(|_| self.simple(CORTAR, 0));
        self.soltar().and(cierre)
    }

    /// Reserva las colas, las pone a cero y se engancha a las del anfitrión.
    fn enganchar(&mut self, contexto: u32, recurso: u32) -> Result<(), Fallo> {
        let Some(c) = &self.conexion else { return Ok(()) };
        let (par, cola) = (c.par, c.cola);
        if self.zonas.is_none() {
            self.zonas = Some(self.dma.coherente(2 * ZONA_DE_COLA)?);
        }
        let Some(z) = &self.zonas else { return Ok(()) };
        z.poner_cero(0, 2 * ZONA_DE_COLA);
        for base in [0, ZONA_DE_COLA] {
            z.escribir::<u32>(base, contexto);
            z.escribir::<u32>(base + 4, recurso);
        }
        let por_cola = cola.div_ceil(PAGINA) + 1;
        let mut m = Vec::new();
        for v in [contexto, recurso, par, SOLO_ENGANCHAR] {
            m.extend_from_slice(&v.to_le_bytes());
        }
        for v in [cola as u64, cola as u64, 2 * por_cola as u64] {
            m.extend_from_slice(&v.to_le_bytes());
        }
        // Primero las páginas de la cola que se produce y luego las de la otra.
        for base in [0, ZONA_DE_COLA] {
            for i in 0..por_cola {
                let marco = z.bus_en(base + i * PAGINA) / PAGINA as u64;
                if self.vmci.paginas_64 {
                    m.extend_from_slice(&marco.to_le_bytes());
                } else {
                    m.extend_from_slice(&(marco as u32).to_le_bytes());
                }
            }
        }
        self.vmci.hiperllamada(vmci::PAR_DE_COLAS, &m)?;
        if let Some(c) = &mut self.conexion {
            c.colas = Some((contexto, recurso));
        }
        Ok(())
    }

    fn recibir(&mut self, d: Datagrama) -> Result<(), Fallo> {
        if d.origen.0 == 0 && d.destino.1 == vmci::SUCESOS {
            return self.suceso(&d.carga);
        }
        if d.destino.1 != CONTROL || d.origen.1 != CONTROL || d.carga.len() < 32 || d.carga[0] != 1 {
            return Ok(());
        }
        let u32_en = |i: usize| u32::from_le_bytes([d.carga[i], d.carga[i + 1], d.carga[i + 2], d.carga[i + 3]]);
        let tipo = d.carga[1];
        let variante = u16::from_le_bytes([d.carga[2], d.carga[3]]);
        let (puerto, destino) = (u32_en(4), u32_en(8));
        let valor = u64::from(u32_en(16)) | u64::from(u32_en(20)) << 32;
        let par = d.origen.0;
        let actual = self.conexion.as_ref().is_some_and(|c| c.par == par && c.puerto == puerto);
        let rechazar = |e: &Enchufe| {
            if tipo == CORTAR { Ok(()) } else { e.paquete(CORTAR, par, puerto, [0; 16], 0) }
        };
        if destino != PUERTO {
            return rechazar(self);
        }
        match tipo {
            PEDIR | PEDIR2 if par == CID_ANFITRION && !self.conectado() && valor != 0 => {
                if tipo == PEDIR2 && variante & AVISO_POR_PAQUETE == 0 {
                    return rechazar(self);
                }
                let cola = if (MIN_COLA..=MAX_COLA as u64).contains(&valor) { valor as usize } else { MAX_COLA };
                self.conexion = Some(Conexion { par, puerto, cola, colas: None });
                let mut dato = [0u8; 16];
                dato[..8].copy_from_slice(&(cola as u64).to_le_bytes());
                if tipo == PEDIR {
                    self.paquete(NEGOCIAR, par, puerto, dato, 0)
                } else {
                    self.paquete(NEGOCIAR2, par, puerto, dato, AVISO_POR_PAQUETE)
                }
            }
            OFRECER if actual && !self.conectado() => {
                let (contexto, recurso) = (u32_en(16), u32_en(20));
                if let Err(f) = self.enganchar(contexto, recurso) {
                    self.conexion = None;
                    rechazar(self)?;
                    return Err(f);
                }
                self.conexiones = self.conexiones.saturating_add(1);
                let mut dato = [0u8; 16];
                dato[..4].copy_from_slice(&contexto.to_le_bytes());
                dato[4..8].copy_from_slice(&recurso.to_le_bytes());
                self.paquete(ENGANCHADO, par, puerto, dato, 0)
            }
            ESCRITO if actual => {
                self.avisar_lector();
                Ok(())
            }
            // Lo de los avisos de espera se cubre mirando las cabeceras.
            LEIDO | 9 | 10 if actual => Ok(()),
            CERRAR if actual => {
                // Lo que quede sin leer se pierde con las colas.
                if valor & CIERRE_COMPLETO == CIERRE_COMPLETO && self.pendientes() == 0 {
                    let corte = self.simple(CORTAR, 0);
                    self.soltar().and(corte)
                } else {
                    self.avisar_lector();
                    Ok(())
                }
            }
            CORTAR if actual => self.soltar(),
            _ => rechazar(self),
        }
    }

    fn suceso(&mut self, carga: &[u8]) -> Result<(), Fallo> {
        if carga.len() < 12 {
            return Ok(());
        }
        let u32_en = |i: usize| u32::from_le_bytes([carga[i], carga[i + 1], carga[i + 2], carga[i + 3]]);
        match u32_en(0) {
            // Tras migrar, el número de contexto puede ser otro.
            SUCESO_CONTEXTO => self.cid = u32_en(8),
            SUCESO_PAR_SOLTO if carga.len() >= 16 => {
                let colas = (u32_en(8), u32_en(12));
                if self.conexion.as_ref().is_some_and(|c| c.colas == Some(colas)) {
                    return self.soltar();
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub fn atender(&mut self) -> Result<(), Fallo> {
        for d in self.vmci.recoger()? {
            self.recibir(d)?;
        }
        Ok(())
    }

    /// Tras una interrupción.
    pub fn interrupcion(&mut self, por_linea: bool) -> Result<(), Fallo> {
        if self.vmci.causa() & vmci::CAUSA_DATAGRAMA != 0 || !por_linea {
            self.atender()?;
        }
        Ok(())
    }

    fn indice(z: &Coherente, d: usize) -> &AtomicU64 {
        // SEGURIDAD: un `u64` alineado dentro de la página de cabecera, que el
        // anfitrión también toca.
        unsafe { &*((z.direccion() + d) as *const AtomicU64) }
    }

    /// Bytes que hay para leer.
    fn pendientes(&self) -> usize {
        let (Some(c), Some(z)) = (&self.conexion, &self.zonas) else { return 0 };
        if c.colas.is_none() {
            return 0;
        }
        let tamano = c.cola as u64;
        let escrita = Self::indice(z, ZONA_DE_COLA + COLA_ESCRITA).load(Ordering::Acquire);
        let cabeza = Self::indice(z, CABEZA_LEIDA).load(Ordering::Relaxed);
        if escrita >= tamano || cabeza >= tamano {
            return 0;
        }
        ((escrita + tamano - cabeza) % tamano) as usize
    }

    fn leer(&mut self, destino: &mut [u8]) -> Result<usize, Fallo> {
        let n = destino.len().min(self.pendientes());
        if n == 0 {
            return Ok(0);
        }
        let (Some(c), Some(z)) = (&self.conexion, &self.zonas) else { return Ok(0) };
        let cabeza = Self::indice(z, CABEZA_LEIDA);
        let desde = cabeza.load(Ordering::Relaxed) as usize;
        let primero = n.min(c.cola - desde);
        z.copiar_de(ZONA_DE_COLA + PAGINA + desde, &mut destino[..primero]);
        z.copiar_de(ZONA_DE_COLA + PAGINA, &mut destino[primero..n]);
        fence(Ordering::SeqCst);
        cabeza.store(((desde + n) % c.cola) as u64, Ordering::Release);
        self.simple(LEIDO, 0)?;
        Ok(n)
    }

    fn escribir(&mut self, datos: &[u8], plazo_ms: u32) -> Result<(), Fallo> {
        let limite = monotonico().saturating_add(i64::from(plazo_ms) * 1_000_000);
        let mut resto = datos;
        while !resto.is_empty() {
            if !self.conectado() {
                return Err(Fallo::nuevo(Causa::Rechazado, "el anfitrión no está conectado"));
            }
            let (Some(c), Some(z)) = (&self.conexion, &self.zonas) else { break };
            let tamano = c.cola;
            let cola = Self::indice(z, COLA_ESCRITA);
            let escrita = cola.load(Ordering::Relaxed) as usize;
            let cabeza = Self::indice(z, ZONA_DE_COLA + CABEZA_LEIDA).load(Ordering::Acquire) as usize;
            if escrita >= tamano || cabeza >= tamano {
                return Err(Fallo::protocolo("los índices de la cola de VMCI no tienen sentido"));
            }
            // Uno menos, para que llena y vacía se distingan.
            let libre = (cabeza + tamano - escrita - 1) % tamano;
            if libre == 0 {
                if monotonico() >= limite {
                    return Err(Fallo::plazo("que el anfitrión haga lugar en el socket"));
                }
                self.atender()?;
                espera::pausa_us(100);
                continue;
            }
            let n = resto.len().min(libre);
            let primero = n.min(tamano - escrita);
            z.copiar_a(PAGINA + escrita, &resto[..primero]);
            z.copiar_a(PAGINA, &resto[primero..n]);
            fence(Ordering::SeqCst);
            cola.store(((escrita + n) % tamano) as u64, Ordering::Release);
            resto = &resto[n..];
            self.simple(ESCRITO, 0)?;
        }
        Ok(())
    }

    pub fn describir(&self) -> String {
        format!(
            "socket de VMware: CID {}, escucha en el puerto {}, {}, {} conexiones",
            self.cid,
            PUERTO,
            if self.conectado() { "conectado" } else { "sin conexión" },
            self.conexiones
        )
    }
}

/// La conexión con el anfitrión, como puerto serie.
pub struct Puerto(pub Arc<Mutex<Enchufe>>);

impl Puerto {
    pub fn caja(e: &Arc<Mutex<Enchufe>>) -> Box<Puerto> {
        Box::new(Puerto(Arc::clone(e)))
    }
}

impl PuertoSerie for Puerto {
    fn modo(&self) -> ModoSerie {
        ModoSerie { baudios: 115_200, bits: 8, paridad: Paridad::Ninguna, paradas: 1, flujo: true }
    }

    fn fijar_modo(&mut self, _modo: ModoSerie) -> Result<(), Fallo> {
        Ok(())
    }

    fn escribir(&self, datos: &[u8], plazo_ms: u32) -> Result<(), Fallo> {
        self.0.tomar().escribir(datos, plazo_ms)
    }

    fn leer(&self, destino: &mut [u8]) -> Result<usize, Fallo> {
        self.0.tomar().leer(destino)
    }

    fn avisar_lectura(&self, avisos: &Avisos, aviso: u32) -> Result<(), Fallo> {
        let avisos = avisos.duplicar()?;
        let mut e = self.0.tomar();
        if e.pendientes() != 0 {
            avisos.avisar(aviso, [0; 4])?;
        }
        e.lector = Some((avisos, aviso));
        Ok(())
    }

    fn vaciar(&self) -> Result<(), Fallo> {
        let mut e = self.0.tomar();
        let mut basura = [0u8; 512];
        // Con un tope: el otro lado puede no dejar de escribir.
        for _ in 0..MAX_COLA / 512 + 1 {
            if e.leer(&mut basura)? == 0 {
                break;
            }
        }
        Ok(())
    }

    fn fijar_dtr_rts(&self, dtr: bool, _rts: bool) -> Result<(), Fallo> {
        if dtr { Ok(()) } else { self.0.tomar().cerrar() }
    }

    fn lineas(&self) -> Result<Lineas, Fallo> {
        let hay = self.0.tomar().conectado();
        Ok(Lineas { cts: hay, dsr: hay, ri: false, cd: hay })
    }

    fn corte(&self, _ms: u32) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("el corte de línea en un socket"))
    }

    fn acpi(&self) -> Option<&dyn AparatoAcpi> {
        None
    }
}
