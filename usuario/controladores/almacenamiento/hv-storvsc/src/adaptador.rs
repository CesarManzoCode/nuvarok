//! El canal: acordar la versión, mandar órdenes SCSI con sus páginas y recibir
//! las respuestas.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::ModoInterrupcion;
use controlador::buses::vmbus::{CanalVmbus, PaqueteVmbus, RangoVmbus};
use controlador::familias::almacenamiento::{ClaseFallo, FalloOrden, InfoUnidad, Limites, Lugar, Sentido, Transporte, sabe};
use controlador::pci::{Coherente, Dma, Tramo};
use controlador::{Avisos, Causa, Con, Fallo, espera};
use hba::{Adaptador, Final, Hallado, Hecho, Pedido};
use scsi::{Rarezas, Resultado};

const AVISO: u32 = 0;
const ANILLO: usize = 128 * 1024;
const PAGINA: u64 = 4096;

/// Operaciones (`vstor_packet_operation`).
const COMPLETADA: u32 = 1;
const RETIRAR: u32 = 2;
const EJECUTAR: u32 = 3;
const REINICIAR_BUS: u32 = 6;
const EMPEZAR: u32 = 7;
const TERMINAR: u32 = 8;
const VERSION: u32 = 9;
const PROPIEDADES: u32 = 10;
const ENUMERAR: u32 = 11;

/// Las de Windows 10, 8.1 y 8: el pedido mide lo mismo en las tres.
const VERSIONES: [u16; 3] = [0x0602, 0x0600, 0x0501];
const PAQUETE: usize = 64;
/// `vmscsi_request` con la extensión de Windows 8.
const LARGO_SRB: u16 = 52;
const SENTIDO: usize = 20;
const CDB: usize = 16;
const COMPLETADO: u16 = 0xB;
/// Las transacciones de la conversación de control.
const DE_CONTROL: u64 = 1 << 32;

const ORDENES: u16 = 64;
const PROPIA: u16 = ORDENES;
const MAX_BYTES: u32 = 1 << 20;

const SRB_BIEN: u8 = 0x01;
const SRB_ABORTADA: u8 = 0x02;
const SRB_ERROR: u8 = 0x04;
const SRB_OCUPADO: u8 = 0x05;
const SRB_NO_VALIDA: u8 = 0x06;
const SRB_SIN_APARATO: u8 = 0x08;
const SRB_PLAZO: u8 = 0x09;
const SRB_PLAZO_SELECCION: u8 = 0x0a;
const SRB_PLAZO_ORDEN: u8 = 0x0b;
const SRB_REINICIO_BUS: u8 = 0x0e;
const SRB_SOBRAN_DATOS: u8 = 0x12;
const SRB_DESCARTADA: u8 = 0x16;
const SRB_LUN_NO_VALIDO: u8 = 0x20;
const SRB_DESTINO_NO_VALIDO: u8 = 0x21;
const SRB_CON_SENTIDO: u8 = 0x80;
const SRB_COLA_CONGELADA: u8 = 0x40;

const SRB_SIN_SINCRONIA: u32 = 0x8;
const SRB_ETIQUETADA: u32 = 0x2;
const SRB_ENTRA: u32 = 0x40;
const SRB_SALE: u32 = 0x80;
const SRB_SIN_CONGELAR: u32 = 0x100;

fn u16_en(b: &[u8], d: usize) -> u16 {
    b.get(d..d + 2).map_or(0, |v| u16::from_le_bytes([v[0], v[1]]))
}

fn u32_en(b: &[u8], d: usize) -> u32 {
    b.get(d..d + 4).map_or(0, |v| u32::from_le_bytes([v[0], v[1], v[2], v[3]]))
}

fn paquete(operacion: u32) -> [u8; PAQUETE] {
    let mut p = [0u8; PAQUETE];
    p[0..4].copy_from_slice(&operacion.to_le_bytes());
    // Que el anfitrión conteste.
    p[4..8].copy_from_slice(&1u32.to_le_bytes());
    p
}

/// Las páginas de unos tramos que solo empiezan y acaban a mitad en los
/// extremos.
fn rango(tramos: &[Tramo]) -> Option<RangoVmbus> {
    let primero = tramos.first()?;
    let mut paginas = Vec::new();
    let mut largo = 0u64;
    for (i, t) in tramos.iter().enumerate() {
        let (desde, hasta) = (t.bus, t.bus.checked_add(t.largo as u64)?);
        if (i != 0 && desde % PAGINA != 0) || (i + 1 != tramos.len() && hasta % PAGINA != 0) {
            return None;
        }
        let mut p = desde / PAGINA;
        while p.checked_mul(PAGINA)? < hasta {
            paginas.push(p);
            p += 1;
        }
        largo = largo.checked_add(t.largo as u64)?;
    }
    Some(RangoVmbus {
        desplazamiento: (primero.bus % PAGINA) as u32,
        largo: u32::try_from(largo).ok()?,
        paginas,
    })
}

struct EnVuelo {
    pedido: u32,
}

pub struct Storvsc {
    canal: Box<dyn CanalVmbus>,
    avisos: Avisos,
    dma: Dma,
    de_ide: bool,
    version: u16,
    max_bytes: u32,
    en_vuelo: BTreeMap<u16, EnVuelo>,
    propia: Option<Final>,
    hechos: Vec<Hecho>,
    control: Option<(u64, Option<Vec<u8>>)>,
    siguiente: u64,
    cambio: bool,
    ausente: bool,
    abierto: bool,
}

impl Storvsc {
    pub fn abrir(canal: Box<dyn CanalVmbus>, avisos: Avisos, de_ide: bool) -> Result<Storvsc, Fallo> {
        let dma = canal.dma().con("el dominio DMA de storvsc")?;
        let mut s = Storvsc {
            canal,
            avisos,
            dma,
            de_ide,
            version: 0,
            max_bytes: 0x10000,
            en_vuelo: BTreeMap::new(),
            propia: None,
            hechos: Vec::new(),
            control: None,
            siguiente: DE_CONTROL,
            cambio: false,
            ausente: false,
            abierto: false,
        };
        s.conectar()?;
        Ok(s)
    }

    /// Manda un paquete de control y espera su respuesta, que debe venir sin
    /// error.
    fn preguntar(&mut self, p: &[u8]) -> Result<Vec<u8>, Fallo> {
        let r = self.preguntar_estado(p)?;
        match (u32_en(&r, 0), u32_en(&r, 8)) {
            (COMPLETADA, 0) => Ok(r),
            (operacion, estado) => Err(Fallo::protocolo(format!(
                "storvsc contestó la operación {} con {} y estado {:#x}",
                u32_en(p, 0),
                operacion,
                estado
            ))),
        }
    }

    fn preguntar_estado(&mut self, p: &[u8]) -> Result<Vec<u8>, Fallo> {
        self.siguiente += 1;
        let transaccion = self.siguiente;
        self.control = Some((transaccion, None));
        self.canal.enviar(transaccion, p, true).con("al mandar a storvsc")?;
        let llego = espera::hasta(5_000_000, || {
            self.recibir();
            self.control.as_ref().is_some_and(|c| c.1.is_some()) || self.ausente
        });
        match self.control.take() {
            Some((_, Some(r))) if llego => Ok(r),
            _ => Err(Fallo::nuevo(Causa::PlazoVencido, format!("storvsc no contestó la operación {}", u32_en(p, 0)))),
        }
    }

    fn conectar(&mut self) -> Result<(), Fallo> {
        self.canal.abrir(ANILLO, ANILLO, &[], &self.avisos, AVISO).con("al abrir el canal de storvsc")?;
        self.abierto = true;
        self.preguntar(&paquete(EMPEZAR))?;
        self.version = 0;
        for version in VERSIONES {
            let mut p = paquete(VERSION);
            p[12..14].copy_from_slice(&version.to_le_bytes());
            if u32_en(&self.preguntar_estado(&p)?, 8) == 0 {
                self.version = version;
                break;
            }
        }
        if self.version == 0 {
            return Err(Fallo::no_soportado("el anfitrión no admite ninguna versión de storvsc que se sepa hablar"));
        }
        let r = self.preguntar(&paquete(PROPIEDADES))?;
        self.max_bytes = u32_en(&r, 24).clamp(4096, MAX_BYTES) & !(PAGINA as u32 - 1);
        self.preguntar(&paquete(TERMINAR))?;
        self.cambio = true;
        Ok(())
    }

    fn respuesta(&self, b: &[u8], pedido: u32) -> Final {
        let srb = b.get(14).copied().unwrap_or(0);
        let scsi = b.get(15).copied().unwrap_or(0);
        let con_sentido = srb & SRB_CON_SENTIDO != 0;
        let largo_sentido = if con_sentido { usize::from(b.get(21).copied().unwrap_or(0)).min(SENTIDO) } else { 0 };
        let movido = u32_en(b, 24).min(pedido);
        let hecha = || {
            Final::Scsi(Resultado {
                estado: scsi,
                sentido: b.get(28..28 + largo_sentido).map(<[u8]>::to_vec).unwrap_or_default(),
                resto: pedido - movido,
            })
        };
        let fallo = |clase, texto: &str| Final::Fallo(FalloOrden::nuevo(clase, String::from(texto)));
        if u32_en(b, 8) != 0 && scsi == 0 {
            return fallo(ClaseFallo::Aparato, "el anfitrión no ejecutó la orden");
        }
        match srb & !(SRB_CON_SENTIDO | SRB_COLA_CONGELADA) {
            SRB_BIEN => hecha(),
            SRB_ERROR | SRB_SOBRAN_DATOS if scsi != 0 || con_sentido => hecha(),
            // El anfitrión avisa así que se movió menos de lo pedido.
            SRB_SOBRAN_DATOS => hecha(),
            SRB_OCUPADO | SRB_REINICIO_BUS | SRB_DESCARTADA => Final::Repetir,
            SRB_SIN_APARATO | SRB_PLAZO_SELECCION | SRB_LUN_NO_VALIDO | SRB_DESTINO_NO_VALIDO => {
                fallo(ClaseFallo::Ausente, "no hay esa unidad")
            }
            SRB_PLAZO | SRB_PLAZO_ORDEN => fallo(ClaseFallo::Plazo, "el anfitrión la dio por vencida"),
            SRB_ABORTADA => fallo(ClaseFallo::Cancelada, "el anfitrión la abortó"),
            SRB_NO_VALIDA => fallo(ClaseFallo::NoSoportado, "el anfitrión no admite esa orden"),
            _ if scsi != 0 => hecha(),
            otro => Final::Fallo(FalloOrden::nuevo(ClaseFallo::Aparato, format!("storvsc: estado SRB {:#x}", otro))),
        }
    }

    fn procesar(&mut self, p: PaqueteVmbus) {
        if p.tipo == COMPLETADO {
            if let Some((t, r)) = &mut self.control
                && *t == p.transaccion
            {
                *r = Some(p.datos);
                return;
            }
            let Ok(ranura) = u16::try_from(p.transaccion) else { return };
            let Some(e) = self.en_vuelo.remove(&ranura) else { return };
            controlador::pci::dma::recoger();
            let fin = self.respuesta(&p.datos, e.pedido);
            if ranura == PROPIA {
                self.propia = Some(fin);
            } else {
                self.hechos.push(Hecho { ranura, fin });
            }
        } else if matches!(u32_en(&p.datos, 0), RETIRAR | ENUMERAR) {
            self.cambio = true;
        }
    }

    fn recibir(&mut self) {
        // Con tope: el anfitrión no puede tenernos aquí para siempre.
        for _ in 0..512 {
            match self.canal.recibir() {
                Ok(Some(p)) => self.procesar(p),
                Ok(None) => break,
                Err(f) => {
                    biblioteca::eprintln!("storvsc: {}", f);
                    self.ausente = true;
                    break;
                }
            }
        }
    }

    fn enviar_orden(
        &mut self,
        ranura: u16,
        destino: u64,
        cdb: &[u8],
        tramos: &[Tramo],
        sentido: Sentido,
        plazo_ms: u32,
    ) -> Result<(), FalloOrden> {
        if cdb.len() > CDB {
            return Err(FalloOrden::no_soportado("un CDB de más de 16 bytes"));
        }
        let rango = if tramos.is_empty() {
            None
        } else {
            let r = rango(tramos).filter(|r| r.largo <= self.max_bytes);
            Some(r.ok_or_else(|| FalloOrden::nuevo(ClaseFallo::Argumento, "la memoria no cabe en un rango de VMBus"))?)
        };
        let largo = rango.as_ref().map_or(0, |r| r.largo);
        let mut p = paquete(EJECUTAR);
        p[12..14].copy_from_slice(&LARGO_SRB.to_le_bytes());
        // Puerto 0, camino 0, destino y unidad.
        p[18] = (destino >> 8) as u8;
        p[19] = destino as u8;
        p[20] = cdb.len() as u8;
        p[21] = SENTIDO as u8;
        let (dato, banderas) = match sentido {
            _ if largo == 0 => (2, 0),
            Sentido::AlAparato => (0, SRB_SALE),
            _ => (1, SRB_ENTRA),
        };
        p[22] = dato;
        p[24..28].copy_from_slice(&largo.to_le_bytes());
        p[28..28 + cdb.len()].copy_from_slice(cdb);
        // Sin etiqueta propia y en cola simple.
        p[50] = 0xff;
        p[51] = 0x20;
        let banderas = banderas | SRB_SIN_SINCRONIA | SRB_ETIQUETADA | SRB_SIN_CONGELAR;
        p[52..56].copy_from_slice(&banderas.to_le_bytes());
        p[56..60].copy_from_slice(&(plazo_ms.div_ceil(1000).max(1)).to_le_bytes());
        let transaccion = u64::from(ranura);
        self.en_vuelo.insert(ranura, EnVuelo { pedido: largo });
        let r = match rango {
            Some(r) => self.canal.enviar_con_paginas(transaccion, &p, &[r]),
            None => self.canal.enviar(transaccion, &p, true),
        };
        r.map_err(|f| {
            self.en_vuelo.remove(&ranura);
            FalloOrden::from(f)
        })
    }

    /// REPORT LUNS a un destino, con memoria propia.
    fn unidades(&mut self, objetivo: u8, memoria: &Coherente) -> Result<Vec<u64>, Fallo> {
        let largo = memoria.largo();
        let cdb = scsi::cdb::listar_luns(largo as u32);
        memoria.poner_cero(0, largo);
        let tramos = [Tramo { bus: memoria.bus(), largo }];
        self.propia = None;
        let destino = u64::from(objetivo) << 8;
        self.enviar_orden(PROPIA, destino, &cdb, &tramos, Sentido::DelAparato, 5_000).map_err(|f| Fallo::protocolo(f.texto))?;
        let llego = espera::hasta(5_000_000, || {
            self.recibir();
            self.propia.is_some() || self.ausente
        });
        match self.propia.take() {
            Some(Final::Scsi(r)) if r.estado == scsi::estado::BIEN => {
                let mut b = alloc::vec![0u8; largo];
                memoria.copiar_de(0, &mut b);
                Ok(scsi::datos::luns(&b).into_iter().filter_map(scsi::datos::lun_simple).map(u64::from).collect())
            }
            Some(_) => Ok(Vec::new()),
            None if llego => Ok(Vec::new()),
            None => Err(Fallo::nuevo(Causa::PlazoVencido, format!("REPORT LUNS al destino {} no terminó", objetivo))),
        }
    }

    fn cerrar(&mut self) {
        if self.abierto {
            if let Err(f) = self.canal.cerrar() {
                biblioteca::eprintln!("storvsc: no se pudo cerrar el canal: {}", f);
            }
            self.abierto = false;
        }
        self.en_vuelo.clear();
        self.hechos.clear();
    }
}

impl Adaptador for Storvsc {
    fn dma(&self) -> Dma {
        self.dma.clone()
    }

    fn modo_interrupcion(&self) -> ModoInterrupcion {
        ModoInterrupcion::Msi
    }

    fn ranuras(&self) -> u16 {
        ORDENES
    }

    fn mandar(&mut self, p: &Pedido<'_>) -> Result<(), FalloOrden> {
        if p.ranura >= ORDENES {
            return Err(FalloOrden::nuevo(ClaseFallo::Argumento, "ranura fuera de rango"));
        }
        self.enviar_orden(p.ranura, p.destino, p.cdb, p.tramos, p.direccion, p.plazo_ms)
    }

    fn empujar(&mut self) {}

    fn recoger(&mut self, hechos: &mut Vec<Hecho>) {
        self.recibir();
        hechos.append(&mut self.hechos);
    }

    fn atender(&mut self, _numero: u32) {
        self.recibir();
    }

    fn revisar(&mut self) -> Result<(), Fallo> {
        if self.abierto && self.canal.retirado() {
            self.ausente = true;
        }
        Ok(())
    }

    fn cambios(&mut self) -> bool {
        core::mem::take(&mut self.cambio)
    }

    fn listar(&mut self) -> Result<Vec<Hallado>, Fallo> {
        let memoria = self.dma.coherente(4096)?;
        // Una controladora IDE tiene un solo destino, que dice su instancia.
        let destinos: Vec<u8> = if self.de_ide {
            alloc::vec![self.canal.instancia()[4]]
        } else {
            alloc::vec![0, 1]
        };
        let paginas = self.max_bytes / PAGINA as u32;
        let mut hallados = Vec::new();
        for objetivo in destinos {
            for unidad in self.unidades(objetivo, &memoria)? {
                let Ok(corta) = u8::try_from(unidad) else { continue };
                let base = InfoUnidad {
                    transporte: Transporte::Virtual,
                    lugar: Lugar { puerto: 0, objetivo: u32::from(objetivo), unidad: u64::from(corta) },
                    limites: Limites {
                        sectores: self.max_bytes / 512,
                        tramos: paginas,
                        bytes_tramo: PAGINA as u32,
                        alineacion: 512,
                        frontera: PAGINA,
                        sin_huecos: PAGINA as u32,
                        profundidad: u32::from(ORDENES) - 1,
                    },
                    sabe: sabe::COLA,
                    ..InfoUnidad::default()
                };
                let clave = u64::from(objetivo) << 8 | u64::from(corta);
                hallados.push(Hallado { clave, base, rarezas: Rarezas::default(), estado: 0 });
            }
        }
        Ok(hallados)
    }

    fn abortar(&mut self, _ranura: u16) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("storvsc no aborta una orden suelta"))
    }

    fn reiniciar_destino(&mut self, _destino: u64) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("storvsc solo reinicia el bus"))
    }

    fn reiniciar(&mut self) -> Result<(), Fallo> {
        let mut p = paquete(REINICIAR_BUS);
        p[12..14].copy_from_slice(&LARGO_SRB.to_le_bytes());
        if let Err(f) = self.preguntar(&p) {
            biblioteca::eprintln!("storvsc: {}", f);
        }
        // Con el canal cerrado el anfitrión ya no toca lo que estaba en curso.
        self.cerrar();
        self.conectar()
    }

    fn vaciar_cache(&mut self) -> Result<(), Fallo> {
        Ok(())
    }

    fn suspender(&mut self) {
        self.cerrar();
    }

    fn reanudar(&mut self) -> Result<bool, Fallo> {
        self.conectar()?;
        Ok(true)
    }

    fn apagar(&mut self) {
        self.cerrar();
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn describir(&self) -> String {
        format!(
            "storvsc {} (protocolo {}.{}), hasta {} KiB por orden",
            if self.de_ide { "IDE" } else { "SCSI" },
            self.version >> 8,
            self.version & 0xff,
            self.max_bytes >> 10
        )
    }
}

impl Drop for Storvsc {
    fn drop(&mut self) {
        self.cerrar();
    }
}
