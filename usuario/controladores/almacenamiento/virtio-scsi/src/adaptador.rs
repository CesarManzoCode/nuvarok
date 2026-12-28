//! Las colas (control, sucesos y una de órdenes) y lo que `hba` pide del
//! hardware.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::ModoInterrupcion;
use comun_virtio::{Cola, Trozo, config16, config32, negociar};
use controlador::buses::virtio::AparatoVirtio;
use controlador::familias::almacenamiento::{ClaseFallo, FalloOrden, InfoUnidad, Limites, Lugar, Sentido, Transporte, sabe};
use controlador::pci::{Coherente, Dma};
use controlador::{Avisos, Causa, Con, Fallo, espera};
use hba::util::{le16, le32, pon32, pon64};
use hba::{Adaptador, Final, Hallado, Hecho, Pedido};
use scsi::{Rarezas, Resultado};

const AVISO_CONTROL: u32 = 0;
const AVISO_SUCESOS: u32 = 1;
const AVISO_ORDENES: u32 = 2;

const HOTPLUG: u64 = 1 << 1;
const CHANGE: u64 = 1 << 2;

/// Tamaños por omisión de la norma: CDB y sentido.
const CDB: usize = 32;
const SENTIDO: usize = 96;
/// Cabecera de la orden (legible) y su respuesta (escribible).
const CABECERA: usize = 19 + CDB;
const RESPUESTA: usize = 12 + SENTIDO;
const POR_ORDEN: usize = 256;
const EN_RESPUESTA: usize = 64;
/// Órdenes a la vez; una más queda para las propias.
const ORDENES: u16 = 64;
const PROPIA: u16 = ORDENES;
const ENTRADAS: u16 = 128;
const SUCESOS: u16 = 16;
const MAX_TRAMOS: u32 = 18;
/// Datos de las órdenes propias (REPORT LUNS).
const DATOS_PROPIOS: usize = 4096;

const RESPUESTA_BIEN: u8 = 0;
const EXCESO: u8 = 1;
const ABORTADA: u8 = 2;
const SIN_DESTINO: u8 = 3;
const REINICIADA: u8 = 4;
const OCUPADO: u8 = 5;
const TRANSPORTE: u8 = 6;

const SUCESO_REINICIO: u32 = 1;
const SUCESO_PARAMETROS: u32 = 3;
const SUCESOS_PERDIDOS: u32 = 1 << 31;

const ABORTAR_ORDEN: u32 = 0;
const REINICIAR_UNIDAD: u32 = 5;

/// El LUN como lo pide virtio-scsi.
fn lun(destino: u64) -> [u8; 8] {
    let (objetivo, unidad) = ((destino >> 16) as u8, destino as u16 & 0x3fff);
    [1, objetivo, 0x40 | (unidad >> 8) as u8, unidad as u8, 0, 0, 0, 0]
}

struct Colas {
    control: Cola,
    sucesos: Cola,
    ordenes: Cola,
}

pub struct Virtio {
    aparato: Box<dyn AparatoVirtio>,
    avisos: Avisos,
    dma: Dma,
    colas: Colas,
    memoria: Coherente,
    control: Coherente,
    sucesos: Coherente,
    datos: Coherente,
    largo_suceso: usize,
    /// La respuesta de la orden propia, cuando llegue.
    propia: Option<()>,
    hechos: Vec<Hecho>,
    cambio: bool,
    max_objetivo: u16,
    max_sectores: u32,
    tramos: u32,
    acordadas: u64,
    ausente: bool,
    parado: bool,
}

fn poner_en_marcha(a: &dyn AparatoVirtio, dma: &Dma, avisos: &Avisos) -> Result<(u64, Colas), Fallo> {
    let acordadas = negociar(a, HOTPLUG | CHANGE, 0)?;
    let colas = Colas {
        control: Cola::crear(a, dma, 0, acordadas, 4)?,
        sucesos: Cola::crear(a, dma, 1, acordadas, SUCESOS * 2)?,
        ordenes: Cola::crear(a, dma, 2, acordadas, ENTRADAS)?,
    };
    colas.control.activar(a, avisos, AVISO_CONTROL)?;
    colas.sucesos.activar(a, avisos, AVISO_SUCESOS)?;
    colas.ordenes.activar(a, avisos, AVISO_ORDENES)?;
    a.listo()?;
    Ok((acordadas, colas))
}

impl Virtio {
    pub fn abrir(aparato: Box<dyn AparatoVirtio>, avisos: Avisos) -> Result<Virtio, Fallo> {
        let dma = aparato.dma().con("el dominio DMA de virtio-scsi")?;
        let a = aparato.as_ref();
        let (acordadas, colas) = poner_en_marcha(a, &dma, &avisos)?;
        let tramos = config32(a, 4)?.clamp(1, MAX_TRAMOS);
        let max_sectores = config32(a, 8)?.clamp(8, 2048);
        let largo_suceso = (config32(a, 16)? as usize).clamp(16, 512);
        let max_objetivo = config16(a, 30)?.min(255);
        let memoria = dma.coherente((usize::from(ORDENES) + 1) * POR_ORDEN)?;
        let control = dma.coherente(64)?;
        let sucesos = dma.coherente(usize::from(SUCESOS) * largo_suceso)?;
        let datos = dma.coherente(DATOS_PROPIOS)?;
        let mut v = Virtio {
            aparato,
            avisos,
            dma,
            colas,
            memoria,
            control,
            sucesos,
            datos,
            largo_suceso,
            propia: None,
            hechos: Vec::new(),
            cambio: false,
            max_objetivo,
            max_sectores,
            tramos,
            acordadas,
            ausente: false,
            parado: false,
        };
        v.poner_sucesos()?;
        Ok(v)
    }

    fn poner_sucesos(&mut self) -> Result<(), Fallo> {
        for i in 0..SUCESOS {
            self.poner_suceso(i)?;
        }
        self.colas.sucesos.avisar_si_hace_falta(self.aparato.as_ref());
        Ok(())
    }

    fn poner_suceso(&mut self, i: u16) -> Result<(), Fallo> {
        let d = usize::from(i) * self.largo_suceso;
        let trozo = Trozo { bus: self.sucesos.bus() + d as u64, largo: self.largo_suceso as u32, escribe: true };
        self.colas.sucesos.poner(&[trozo], u32::from(i))
    }

    fn recoger_sucesos(&mut self) {
        while let Some(u) = self.colas.sucesos.usado() {
            let i = u.ficha as u16;
            if i >= SUCESOS {
                continue;
            }
            let mut b = [0u8; 16];
            self.sucesos.copiar_de(usize::from(i) * self.largo_suceso, &mut b);
            let suceso = le32(&b, 0);
            if suceso & SUCESOS_PERDIDOS != 0 || matches!(suceso, SUCESO_REINICIO | SUCESO_PARAMETROS) {
                self.cambio = true;
            }
            if let Err(f) = self.poner_suceso(i) {
                biblioteca::eprintln!("virtio-scsi: {}", f);
            }
        }
        let _ = self.colas.sucesos.pedir_avisos();
        self.colas.sucesos.avisar_si_hace_falta(self.aparato.as_ref());
    }

    /// Arma la orden de la ranura y la pone en la cola.
    fn poner_orden(&mut self, ranura: u16, destino: u64, cdb: &[u8], tramos: &[(u64, u32)], lee: bool) -> Result<(), FalloOrden> {
        if cdb.len() > CDB {
            return Err(FalloOrden::no_soportado("un CDB de más de 32 bytes"));
        }
        let base = usize::from(ranura) * POR_ORDEN;
        let mut c = [0u8; CABECERA];
        c[0..8].copy_from_slice(&lun(destino));
        pon64(&mut c, 8, u64::from(ranura));
        c[19..19 + cdb.len()].copy_from_slice(cdb);
        self.memoria.copiar_a(base, &c);
        self.memoria.poner_cero(base + EN_RESPUESTA, RESPUESTA);
        // Sin respuesta escrita, cuenta como fallo.
        self.memoria.copiar_a(base + EN_RESPUESTA + 11, &[0xff]);
        let bus = self.memoria.bus() + base as u64;
        let mut trozos = Vec::with_capacity(tramos.len() + 2);
        trozos.push(Trozo { bus, largo: CABECERA as u32, escribe: false });
        let respuesta = Trozo { bus: bus + EN_RESPUESTA as u64, largo: RESPUESTA as u32, escribe: true };
        if lee {
            trozos.push(respuesta);
        }
        trozos.extend(tramos.iter().map(|&(bus, largo)| Trozo { bus, largo, escribe: lee }));
        if !lee {
            trozos.push(respuesta);
        }
        self.colas.ordenes.poner(&trozos, u32::from(ranura)).map_err(FalloOrden::from)
    }

    fn resultado(&self, ranura: u16) -> Final {
        let mut r = [0u8; RESPUESTA];
        self.memoria.copiar_de(usize::from(ranura) * POR_ORDEN + EN_RESPUESTA, &mut r);
        let largo_sentido = (le32(&r, 0) as usize).min(SENTIDO);
        let fallo = |clase, texto: String| Final::Fallo(FalloOrden::nuevo(clase, texto));
        match r[11] {
            RESPUESTA_BIEN => Final::Scsi(Resultado {
                estado: r[10],
                sentido: r[12..12 + largo_sentido].to_vec(),
                resto: le32(&r, 4),
            }),
            EXCESO => fallo(ClaseFallo::Argumento, String::from("la orden pide más datos de los que trae")),
            ABORTADA => fallo(ClaseFallo::Cancelada, String::from("el anfitrión la abortó")),
            SIN_DESTINO => fallo(ClaseFallo::Ausente, String::from("no hay ese destino")),
            REINICIADA | OCUPADO => Final::Repetir,
            TRANSPORTE => fallo(ClaseFallo::Enlace, String::from("se perdió el enlace con la unidad")),
            otra => fallo(ClaseFallo::Aparato, format!("el anfitrión contestó {} (estado calificado {:#x})", otra, le16(&r, 8))),
        }
    }

    fn cosechar(&mut self) {
        while let Some(u) = self.colas.ordenes.usado() {
            controlador::pci::dma::recoger();
            let ranura = u.ficha as u16;
            if ranura == PROPIA {
                self.propia = Some(());
            } else if ranura < ORDENES {
                let fin = self.resultado(ranura);
                self.hechos.push(Hecho { ranura, fin });
            }
        }
        if self.colas.ordenes.rota() {
            self.ausente = true;
        }
    }

    /// REPORT LUNS al destino `objetivo`; sin destino, ninguna.
    fn unidades(&mut self, objetivo: u8) -> Result<Vec<u64>, Fallo> {
        let destino = u64::from(objetivo) << 16;
        let cdb = scsi::cdb::listar_luns(DATOS_PROPIOS as u32);
        self.datos.poner_cero(0, DATOS_PROPIOS);
        let tramos = [(self.datos.bus(), DATOS_PROPIOS as u32)];
        self.propia = None;
        self.poner_orden(PROPIA, destino, &cdb, &tramos, true).map_err(|f| Fallo::protocolo(f.texto))?;
        self.colas.ordenes.avisar_si_hace_falta(self.aparato.as_ref());
        let fin = espera::hasta(5_000_000, || {
            self.cosechar();
            self.propia.is_some()
        });
        if !fin {
            return Err(Fallo::nuevo(Causa::PlazoVencido, format!("REPORT LUNS al destino {} no terminó", objetivo)));
        }
        match self.resultado(PROPIA) {
            Final::Scsi(r) if r.estado == scsi::estado::BIEN => {
                let mut b = alloc::vec![0u8; DATOS_PROPIOS];
                self.datos.copiar_de(0, &mut b);
                Ok(scsi::datos::luns(&b).into_iter().filter_map(scsi::datos::lun_simple).map(u64::from).collect())
            }
            // Los que no contestan REPORT LUNS tienen al menos la unidad 0.
            Final::Scsi(r) if r.estado == scsi::estado::REVISAR => Ok(alloc::vec![0]),
            _ => Ok(Vec::new()),
        }
    }

    /// Una función de administración de tareas por la cola de control.
    fn administrar(&mut self, funcion: u32, destino: u64, orden: u16) -> Result<(), Fallo> {
        let mut c = [0u8; 24];
        pon32(&mut c, 4, funcion);
        c[8..16].copy_from_slice(&lun(destino));
        pon64(&mut c, 16, u64::from(orden));
        self.control.copiar_a(0, &c);
        self.control.copiar_a(32, &[0xff]);
        let trozos = [
            Trozo { bus: self.control.bus(), largo: 24, escribe: false },
            Trozo { bus: self.control.bus() + 32, largo: 1, escribe: true },
        ];
        self.colas.control.poner(&trozos, 0)?;
        self.colas.control.avisar_si_hace_falta(self.aparato.as_ref());
        espera::exigir("una función de tareas de virtio-scsi", 5_000_000, || self.colas.control.hay_usados())?;
        self.colas.control.usado();
        let _ = self.colas.control.pedir_avisos();
        let mut r = [0u8; 1];
        self.control.copiar_de(32, &mut r);
        // 0 hecha y 10 lograda.
        if matches!(r[0], 0 | 10) {
            Ok(())
        } else {
            Err(Fallo::nuevo(Causa::Rechazado, format!("el anfitrión contestó {} a la función de tareas {}", r[0], funcion)))
        }
    }

    fn rehacer(&mut self) -> Result<(), Fallo> {
        let (acordadas, colas) = poner_en_marcha(self.aparato.as_ref(), &self.dma, &self.avisos)?;
        (self.acordadas, self.colas, self.parado) = (acordadas, colas, false);
        self.hechos.clear();
        self.cambio = true;
        self.poner_sucesos()
    }
}

impl Adaptador for Virtio {
    fn dma(&self) -> Dma {
        self.dma.clone()
    }

    fn modo_interrupcion(&self) -> ModoInterrupcion {
        ModoInterrupcion::MsiX
    }

    fn ranuras(&self) -> u16 {
        // Sin tablas indirectas cada orden gasta un descriptor por trozo.
        let directas = self.colas.ordenes.tamano() / (self.tramos as u16 + 2);
        if self.colas.ordenes.tamano() >= ENTRADAS { ORDENES } else { directas.clamp(2, ORDENES) }
    }

    fn mandar(&mut self, p: &Pedido<'_>) -> Result<(), FalloOrden> {
        if p.ranura >= ORDENES || p.tramos.len() > self.tramos as usize {
            return Err(FalloOrden::nuevo(ClaseFallo::Argumento, "la orden no cabe en la cola"));
        }
        let tramos: Vec<(u64, u32)> = p.tramos.iter().map(|t| (t.bus, t.largo as u32)).collect();
        self.poner_orden(p.ranura, p.destino, p.cdb, &tramos, p.direccion == Sentido::DelAparato)
    }

    fn empujar(&mut self) {
        self.colas.ordenes.avisar_si_hace_falta(self.aparato.as_ref());
    }

    fn recoger(&mut self, hechos: &mut Vec<Hecho>) {
        self.cosechar();
        hechos.append(&mut self.hechos);
    }

    fn atender(&mut self, _numero: u32) {
        if self.parado {
            return;
        }
        // Sin una interrupción por cola, cualquier aviso puede traer cualquiera.
        for cola in [AVISO_CONTROL, AVISO_SUCESOS, AVISO_ORDENES] {
            if let Err(f) = self.aparato.confirmar(cola as u16) {
                biblioteca::eprintln!("virtio-scsi: {}", f);
                break;
            }
        }
        self.recoger_sucesos();
        loop {
            self.cosechar();
            if !self.colas.ordenes.pedir_avisos() {
                break;
            }
        }
    }

    fn revisar(&mut self) -> Result<(), Fallo> {
        if self.parado {
            return Ok(());
        }
        self.recoger_sucesos();
        if self.aparato.necesita_reinicio() {
            return Err(Fallo::protocolo("el anfitrión pidió reiniciar virtio-scsi"));
        }
        if self.colas.ordenes.rota() {
            return Err(Fallo::protocolo("la cola de órdenes quedó rota"));
        }
        Ok(())
    }

    fn cambios(&mut self) -> bool {
        core::mem::take(&mut self.cambio)
    }

    fn listar(&mut self) -> Result<Vec<Hallado>, Fallo> {
        let mut hallados = Vec::new();
        for objetivo in 0..=self.max_objetivo as u8 {
            for unidad in self.unidades(objetivo)? {
                let destino = u64::from(objetivo) << 16 | unidad;
                let base = InfoUnidad {
                    transporte: Transporte::Scsi,
                    lugar: Lugar { puerto: 0, objetivo: u32::from(objetivo), unidad },
                    limites: Limites {
                        sectores: self.max_sectores,
                        tramos: self.tramos,
                        bytes_tramo: 65536,
                        alineacion: 4,
                        frontera: 0,
                        sin_huecos: 0,
                        profundidad: u32::from(self.ranuras()) - 1,
                    },
                    sabe: sabe::COLA,
                    ..InfoUnidad::default()
                };
                hallados.push(Hallado { clave: destino, base, rarezas: Rarezas::default(), estado: 0 });
            }
        }
        Ok(hallados)
    }

    fn abortar(&mut self, ranura: u16) -> Result<(), Fallo> {
        let mut c = [0u8; 16];
        self.memoria.copiar_de(usize::from(ranura.min(PROPIA)) * POR_ORDEN, &mut c);
        let destino = u64::from(c[1]) << 16 | u64::from(u16::from_be_bytes([c[2] & 0x3f, c[3]]));
        self.administrar(ABORTAR_ORDEN, destino, ranura)
    }

    fn reiniciar_destino(&mut self, destino: u64) -> Result<(), Fallo> {
        self.administrar(REINICIAR_UNIDAD, destino, 0)
    }

    fn reiniciar(&mut self) -> Result<(), Fallo> {
        self.rehacer()
    }

    fn vaciar_cache(&mut self) -> Result<(), Fallo> {
        Ok(())
    }

    fn suspender(&mut self) {
        match self.aparato.reiniciar() {
            Ok(()) => self.parado = true,
            Err(f) => biblioteca::eprintln!("virtio-scsi: no se detuvo el aparato: {}", f),
        }
    }

    fn reanudar(&mut self) -> Result<bool, Fallo> {
        self.rehacer()?;
        Ok(true)
    }

    fn apagar(&mut self) {
        if !self.parado {
            self.suspender();
        }
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn describir(&self) -> String {
        format!(
            "virtio-scsi: hasta {} destinos, {} tramos por orden, cola de {}, características {:#x}",
            u32::from(self.max_objetivo) + 1,
            self.tramos,
            self.colas.ordenes.tamano(),
            self.acordadas
        )
    }
}

impl Drop for Virtio {
    fn drop(&mut self) {
        self.apagar();
    }
}
