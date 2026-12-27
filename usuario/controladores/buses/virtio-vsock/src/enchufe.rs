//! El protocolo del socket: paquetes, una conexión de tipo corriente y su
//! control de flujo (5.10.6).

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::sinc::Mutex;
use biblioteca::tiempo::monotonico;
use comun_virtio::{Cola, Trozo, config64, negociar};
use controlador::avisos::Avisos;
use controlador::buses::acpi::AparatoAcpi;
use controlador::buses::serie::{Lineas, ModoSerie, Paridad, PuertoSerie};
use controlador::buses::virtio::AparatoVirtio;
use controlador::pci::{Coherente, Dma};
use controlador::{Causa, Fallo, espera};

/// El puerto en que escucha el huésped.
pub const PUERTO: u32 = 1024;
const CID_ANFITRION: u64 = 2;

const CABECERA: usize = 44;
const BUFER: usize = 4096;
const RECEPCIONES: usize = 16;
/// Lo que se anuncia para recibir en la conexión.
const ESPACIO: u32 = 64 * 1024;
const PLAZO_US: u64 = 500_000;

const TIPO_CORRIENTE: u16 = 1;
const OP_PEDIR: u16 = 1;
const OP_ACEPTAR: u16 = 2;
const OP_CORTAR: u16 = 3;
const OP_CERRAR: u16 = 4;
const OP_DATOS: u16 = 5;
const OP_CREDITO: u16 = 6;
const OP_PEDIR_CREDITO: u16 = 7;
const CIERRE_COMPLETO: u32 = 3;
const SUCESO_TRANSPORTE_REINICIADO: u32 = 0;

const AVISO_RECEPCION: u32 = 1;
const AVISO_ENVIO: u32 = 2;
const AVISO_SUCESOS: u32 = 3;

struct Paquete {
    origen_cid: u64,
    destino_cid: u64,
    origen: u32,
    destino: u32,
    tipo: u16,
    op: u16,
    banderas: u32,
    espacio: u32,
    reenviados: u32,
}

impl Paquete {
    fn leer(b: &[u8; CABECERA]) -> (Paquete, u32) {
        let u16_en = |d: usize| u16::from_le_bytes([b[d], b[d + 1]]);
        let u32_en = |d: usize| u32::from_le_bytes([b[d], b[d + 1], b[d + 2], b[d + 3]]);
        let u64_en = |d: usize| u64::from(u32_en(d)) | u64::from(u32_en(d + 4)) << 32;
        let p = Paquete {
            origen_cid: u64_en(0),
            destino_cid: u64_en(8),
            origen: u32_en(16),
            destino: u32_en(20),
            tipo: u16_en(28),
            op: u16_en(30),
            banderas: u32_en(32),
            espacio: u32_en(36),
            reenviados: u32_en(40),
        };
        (p, u32_en(24))
    }

    fn escribir(&self, largo: u32) -> [u8; CABECERA] {
        let mut b = [0u8; CABECERA];
        b[0..8].copy_from_slice(&self.origen_cid.to_le_bytes());
        b[8..16].copy_from_slice(&self.destino_cid.to_le_bytes());
        b[16..20].copy_from_slice(&self.origen.to_le_bytes());
        b[20..24].copy_from_slice(&self.destino.to_le_bytes());
        b[24..28].copy_from_slice(&largo.to_le_bytes());
        b[28..30].copy_from_slice(&self.tipo.to_le_bytes());
        b[30..32].copy_from_slice(&self.op.to_le_bytes());
        b[32..36].copy_from_slice(&self.banderas.to_le_bytes());
        b[36..40].copy_from_slice(&self.espacio.to_le_bytes());
        b[40..44].copy_from_slice(&self.reenviados.to_le_bytes());
        b
    }
}

struct Conexion {
    par_cid: u64,
    par: u32,
    /// El control de flujo del otro lado y lo que se le mandó.
    su_espacio: u32,
    sus_reenviados: u32,
    mandados: u32,
    /// Lo que se le dijo que se había consumido.
    dicho: u32,
    consumidos: u32,
}

struct Marcha {
    recepcion: Cola,
    envio: Cola,
    sucesos: Cola,
    entradas: Coherente,
    salida: Coherente,
    avisos_del_aparato: Coherente,
    enviando: bool,
}

pub struct Enchufe {
    aparato: Box<dyn AparatoVirtio>,
    dma: Dma,
    avisos: Avisos,
    marcha: Option<Marcha>,
    cid: u64,
    conexion: Option<Conexion>,
    recibido: VecDeque<u8>,
    lector: Option<(Avisos, u32)>,
    conexiones: u64,
}

impl Marcha {
    fn mandar(&mut self, aparato: &dyn AparatoVirtio, p: &Paquete, datos: &[u8]) -> Result<(), Fallo> {
        if self.enviando {
            espera::exigir("el envío anterior del socket virtio", PLAZO_US, || self.envio.usado().is_some())?;
            self.enviando = false;
        }
        let largo = datos.len().min(BUFER);
        self.salida.copiar_a(0, &p.escribir(largo as u32));
        self.salida.copiar_a(CABECERA, &datos[..largo]);
        let trozos = [Trozo { bus: self.salida.bus(), largo: (CABECERA + largo) as u32, escribe: false }];
        self.envio.poner(&trozos, 0)?;
        self.enviando = true;
        self.envio.avisar_si_hace_falta(aparato);
        espera::exigir("que el anfitrión tome el paquete del socket", PLAZO_US, || self.envio.usado().is_some())?;
        self.enviando = false;
        Ok(())
    }

    fn poner_entrada(&mut self, i: u32) -> Result<(), Fallo> {
        let bus = self.entradas.bus_en(i as usize * BUFER);
        self.recepcion.poner(&[Trozo { bus, largo: BUFER as u32, escribe: true }], i)
    }

    fn poner_suceso(&mut self, i: u32) -> Result<(), Fallo> {
        let bus = self.avisos_del_aparato.bus_en(i as usize * 4);
        self.sucesos.poner(&[Trozo { bus, largo: 4, escribe: true }], i)
    }
}

impl Enchufe {
    pub fn nuevo(aparato: Box<dyn AparatoVirtio>, avisos: Avisos) -> Result<Enchufe, Fallo> {
        let dma = aparato.dma()?;
        let mut e = Enchufe {
            aparato,
            dma,
            avisos,
            marcha: None,
            cid: 0,
            conexion: None,
            recibido: VecDeque::new(),
            lector: None,
            conexiones: 0,
        };
        e.arrancar()?;
        Ok(e)
    }

    pub fn arrancar(&mut self) -> Result<(), Fallo> {
        let aparato = &*self.aparato;
        let rasgos = negociar(aparato, 0, 0)?;
        self.marcha = None;
        self.conexion = None;
        let recepcion = Cola::crear(aparato, &self.dma, 0, rasgos, RECEPCIONES as u16)?;
        recepcion.activar(aparato, &self.avisos, AVISO_RECEPCION)?;
        let mut envio = Cola::crear(aparato, &self.dma, 1, rasgos, 4)?;
        envio.activar(aparato, &self.avisos, AVISO_ENVIO)?;
        envio.callar();
        let sucesos = Cola::crear(aparato, &self.dma, 2, rasgos, 4)?;
        sucesos.activar(aparato, &self.avisos, AVISO_SUCESOS)?;
        aparato.listo()?;
        let mut m = Marcha {
            recepcion,
            envio,
            sucesos,
            entradas: self.dma.coherente(RECEPCIONES * BUFER)?,
            salida: self.dma.coherente(CABECERA + BUFER)?,
            avisos_del_aparato: self.dma.coherente(16)?,
            enviando: false,
        };
        for i in 0..RECEPCIONES as u32 {
            if m.poner_entrada(i).is_err() {
                break;
            }
        }
        for i in 0..4 {
            if m.poner_suceso(i).is_err() {
                break;
            }
        }
        m.recepcion.avisar_si_hace_falta(aparato);
        m.sucesos.avisar_si_hace_falta(aparato);
        self.cid = config64(aparato, 0)? & 0xFFFF_FFFF;
        self.marcha = Some(m);
        self.atender(AVISO_RECEPCION)
    }

    pub fn detener(&mut self) -> Result<(), Fallo> {
        let r = self.aparato.reiniciar();
        self.marcha = None;
        self.conexion = None;
        r
    }

    pub fn ausente(&self) -> bool {
        self.marcha.is_some() && self.aparato.necesita_reinicio()
    }

    fn contestar(&mut self, op: u16, banderas: u32, datos: &[u8], par_cid: u64, par: u32) -> Result<(), Fallo> {
        let Some(m) = &mut self.marcha else { return Err(Fallo::nuevo(Causa::Suspendido, "el socket virtio está quieto")) };
        let consumidos = self.conexion.as_ref().filter(|c| c.par == par).map_or(0, |c| c.consumidos);
        let p = Paquete {
            origen_cid: self.cid,
            destino_cid: par_cid,
            origen: PUERTO,
            destino: par,
            tipo: TIPO_CORRIENTE,
            op,
            banderas,
            espacio: ESPACIO,
            reenviados: consumidos,
        };
        m.mandar(&*self.aparato, &p, datos)?;
        if let Some(c) = &mut self.conexion
            && c.par == par
        {
            c.dicho = consumidos;
        }
        Ok(())
    }

    fn recibir(&mut self, p: Paquete, datos: &[u8]) -> Result<(), Fallo> {
        if p.destino_cid != self.cid {
            return Ok(());
        }
        let actual = self.conexion.as_ref().is_some_and(|c| c.par == p.origen && c.par_cid == p.origen_cid);
        if p.tipo != TIPO_CORRIENTE || p.destino != PUERTO {
            return if p.op == OP_CORTAR { Ok(()) } else { self.cortar_a(&p) };
        }
        if let Some(c) = &mut self.conexion
            && actual
        {
            c.su_espacio = p.espacio;
            c.sus_reenviados = p.reenviados;
        }
        match p.op {
            OP_PEDIR if self.conexion.is_none() && p.origen_cid == CID_ANFITRION => {
                self.recibido.clear();
                self.conexion = Some(Conexion {
                    par_cid: p.origen_cid,
                    par: p.origen,
                    su_espacio: p.espacio,
                    sus_reenviados: p.reenviados,
                    mandados: 0,
                    dicho: 0,
                    consumidos: 0,
                });
                self.conexiones = self.conexiones.saturating_add(1);
                self.contestar(OP_ACEPTAR, 0, &[], p.origen_cid, p.origen)?;
            }
            OP_DATOS if actual => {
                if self.recibido.len() + datos.len() > ESPACIO as usize {
                    // No respetó el espacio anunciado.
                    self.conexion = None;
                    return self.cortar_a(&p);
                }
                let estaba_vacio = self.recibido.is_empty();
                self.recibido.extend(datos);
                if estaba_vacio {
                    self.avisar_lector();
                }
            }
            OP_PEDIR_CREDITO if actual => self.contestar(OP_CREDITO, 0, &[], p.origen_cid, p.origen)?,
            OP_CREDITO if actual => {}
            OP_CERRAR if actual => {
                if p.banderas & CIERRE_COMPLETO == CIERRE_COMPLETO {
                    self.conexion = None;
                    self.avisar_lector();
                    self.cortar_a(&p)?;
                }
            }
            OP_CORTAR => {
                if actual {
                    self.conexion = None;
                    self.avisar_lector();
                }
            }
            _ => self.cortar_a(&p)?,
        }
        Ok(())
    }

    fn cortar_a(&mut self, p: &Paquete) -> Result<(), Fallo> {
        self.contestar(OP_CORTAR, 0, &[], p.origen_cid, p.origen)
    }

    fn avisar_lector(&mut self) {
        if let Some((avisos, aviso)) = &self.lector
            && avisos.avisar(*aviso, [0; 4]).is_err()
        {
            self.lector = None;
        }
    }

    /// Un paquete recibido, si hay.
    fn siguiente(&mut self) -> Result<Option<(Paquete, Vec<u8>)>, Fallo> {
        let Some(m) = &mut self.marcha else { return Ok(None) };
        loop {
            let u = match m.recepcion.usado() {
                Some(u) => u,
                None if m.recepcion.pedir_avisos() => continue,
                None => return Ok(None),
            };
            let inicio = u.ficha as usize * BUFER;
            if inicio + BUFER > m.entradas.largo() {
                return Err(Fallo::protocolo("el socket virtio devolvió un búfer que no existe"));
            }
            let escrito = (u.largo as usize).min(BUFER);
            let mut cabecera = [0u8; CABECERA];
            m.entradas.copiar_de(inicio, &mut cabecera);
            let (p, largo) = Paquete::leer(&cabecera);
            let largo = (largo as usize).min(escrito.saturating_sub(CABECERA));
            let mut datos = alloc::vec![0u8; largo];
            if largo > 0 {
                m.entradas.copiar_de(inicio + CABECERA, &mut datos);
            }
            m.poner_entrada(u.ficha)?;
            m.recepcion.avisar_si_hace_falta(&*self.aparato);
            if escrito >= CABECERA {
                return Ok(Some((p, datos)));
            }
        }
    }

    fn atender_sucesos(&mut self) -> Result<(), Fallo> {
        let mut reiniciado = false;
        if let Some(m) = &mut self.marcha {
            while let Some(u) = m.sucesos.usado() {
                let mut id = [0u8; 4];
                if u.ficha < 4 {
                    m.avisos_del_aparato.copiar_de(u.ficha as usize * 4, &mut id);
                    reiniciado |= u32::from_le_bytes(id) == SUCESO_TRANSPORTE_REINICIADO;
                    m.poner_suceso(u.ficha)?;
                }
            }
            m.sucesos.avisar_si_hace_falta(&*self.aparato);
            m.sucesos.pedir_avisos();
        }
        if reiniciado {
            // Migración: las conexiones se caen y el CID puede ser otro.
            self.conexion = None;
            self.cid = config64(&*self.aparato, 0)? & 0xFFFF_FFFF;
            self.avisar_lector();
        }
        Ok(())
    }

    pub fn atender(&mut self, numero: u32) -> Result<(), Fallo> {
        for _ in 0..256 {
            let Some((p, datos)) = self.siguiente()? else { break };
            self.recibir(p, &datos)?;
        }
        self.atender_sucesos()?;
        if self.marcha.is_some() {
            self.aparato.confirmar(match numero {
                AVISO_SUCESOS => 2,
                AVISO_ENVIO => 1,
                _ => 0,
            })?;
        }
        Ok(())
    }

    fn escribir(&mut self, datos: &[u8], plazo_ms: u32) -> Result<(), Fallo> {
        let limite = monotonico().saturating_add(i64::from(plazo_ms) * 1_000_000);
        let mut resto = datos;
        let mut pedido = false;
        while !resto.is_empty() {
            let Some(c) = &self.conexion else {
                return Err(Fallo::nuevo(Causa::Rechazado, "el anfitrión no está conectado"));
            };
            let (par_cid, par) = (c.par_cid, c.par);
            let libre = c.su_espacio.saturating_sub(c.mandados.wrapping_sub(c.sus_reenviados)) as usize;
            if libre == 0 {
                if monotonico() >= limite {
                    return Err(Fallo::plazo("que el anfitrión haga lugar en el socket"));
                }
                if !pedido {
                    pedido = true;
                    self.contestar(OP_PEDIR_CREDITO, 0, &[], par_cid, par)?;
                }
                match self.siguiente()? {
                    Some((p, d)) => self.recibir(p, &d)?,
                    None => espera::pausa_us(100),
                }
                continue;
            }
            let n = resto.len().min(libre).min(BUFER);
            self.contestar(OP_DATOS, 0, &resto[..n], par_cid, par)?;
            if let Some(c) = &mut self.conexion {
                c.mandados = c.mandados.wrapping_add(n as u32);
            }
            resto = &resto[n..];
            pedido = false;
        }
        Ok(())
    }

    fn leer(&mut self, destino: &mut [u8]) -> Result<usize, Fallo> {
        let n = destino.len().min(self.recibido.len());
        for (d, b) in destino.iter_mut().zip(self.recibido.drain(..n)) {
            *d = b;
        }
        let mut avisar = None;
        if let Some(c) = &mut self.conexion {
            c.consumidos = c.consumidos.wrapping_add(n as u32);
            if c.consumidos.wrapping_sub(c.dicho) >= ESPACIO / 4 {
                avisar = Some((c.par_cid, c.par));
            }
        }
        if let Some((cid, par)) = avisar {
            self.contestar(OP_CREDITO, 0, &[], cid, par)?;
        }
        Ok(n)
    }

    fn cerrar(&mut self) -> Result<(), Fallo> {
        let Some(c) = self.conexion.as_ref().map(|c| (c.par_cid, c.par)) else { return Ok(()) };
        self.contestar(OP_CERRAR, CIERRE_COMPLETO, &[], c.0, c.1)
    }

    pub fn describir(&self) -> String {
        format!(
            "socket virtio: CID {}, escucha en el puerto {}, {}, {} conexiones, {} bytes sin leer",
            self.cid,
            PUERTO,
            if self.conexion.is_some() { "conectado" } else { "sin conexión" },
            self.conexiones,
            self.recibido.len()
        )
    }
}

/// La conexión con el anfitrión, como puerto serie.
pub struct Puerto(pub Arc<Mutex<Enchufe>>);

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
        if !e.recibido.is_empty() {
            avisos.avisar(aviso, [0; 4])?;
        }
        e.lector = Some((avisos, aviso));
        Ok(())
    }

    fn vaciar(&self) -> Result<(), Fallo> {
        let mut e = self.0.tomar();
        let mut basura = [0u8; 512];
        while e.leer(&mut basura)? > 0 {}
        Ok(())
    }

    fn fijar_dtr_rts(&self, dtr: bool, _rts: bool) -> Result<(), Fallo> {
        if dtr { Ok(()) } else { self.0.tomar().cerrar() }
    }

    fn lineas(&self) -> Result<Lineas, Fallo> {
        let hay = self.0.tomar().conexion.is_some();
        Ok(Lineas { cts: hay, dsr: hay, ri: false, cd: hay })
    }

    fn corte(&self, _ms: u32) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("el corte de línea en un socket"))
    }

    fn acpi(&self) -> Option<&dyn AparatoAcpi> {
        None
    }
}
