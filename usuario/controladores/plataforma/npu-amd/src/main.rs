//! La NPU de AMD (XDNA con arreglo AIE2 y AIE2P: Phoenix, Hawk Point, Strix,
//! Strix Halo y Krackan): el PSP carga su firmware, la SMU la enciende, y se
//! habla con él por buzones para crear contextos en columnas, mapearles su
//! montón y ejecutar órdenes. El programa compilado lo trae el cliente.
//!
//! Sin PASID todos los contextos direccionan por el mismo dominio del aparato:
//! no están aislados entre sí en la memoria.

#![no_std]
#![no_main]

extern crate alloc;

mod barras;
mod buzon;
mod chips;
mod memoria;
mod mensajes;
mod psp;

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::monotonico;
use controlador::familias::plataforma::{
    Clase, ControladorPlataforma, IdParte, InfoAcelerador, Lectura, Novedad, Orden, OrdenAcelerador, Parte, Plataforma,
    Respuesta, Suceso, SucesoAcelerador, ZonaAcelerador,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::pci::capacidades::Capacidades;
use controlador::pci::dma::{Coherente, Dma};
use controlador::pci::irq::Vectores;
use controlador::{Causa, Con, Contexto, Fallo, Regla, espera};
use nv::Aparato;

use crate::barras::Barras;
use crate::buzon::{Anillo, Canal, Respuesta as Mensaje};
use crate::chips::{Chip, INTERRUMPIR, ORDEN_NPU, PROPIEDADES, SOLO_TEMPORAL};
use crate::memoria::{ALINEACION_MONTON, Bufer, MONTON_BASE, MONTON_BYTES, Monton, PAGINA};
use crate::mensajes::Orden as OrdenFirmware;

controlador::modulo! {
    nombre: "ctl-plataforma-npu-amd",
    familia: Plataforma,
    reglas: &[Regla::pci(0x1022, 0x1502).dato(0), Regla::pci(0x1022, 0x17f0).dato(1)],
    firmware: &[
        "amdnpu/1502_00/npu_7.sbin",
        "amdnpu/1502_00/npu.sbin",
        "amdnpu/17f0_10/npu_7.sbin",
        "amdnpu/17f0_10/npu.sbin",
        "amdnpu/17f0_11/npu_7.sbin",
        "amdnpu/17f0_11/npu.sbin",
    ],
    iniciar: iniciar,
}

const PARTE: IdParte = 0;
const SEGUNDO: i64 = 1_000_000_000;
/// Sin trabajos durante esto, se apaga.
const OCIO_NS: i64 = 5 * SEGUNDO;
/// Un contexto con órdenes en vuelo que no contesta en esto está colgado.
const CUELGUE_NS: i64 = 2 * SEGUNDO;
const VIGILIA_NS: i64 = SEGUNDO / 2;
const RECUPERACIONES: u32 = 3;
const PLAZO_PEDIDO: u64 = 1_000_000;
const MAGIA_GESTION: u32 = 0x5550_4E5F;
const VECTORES: u32 = 32;
/// Órdenes en vuelo por contexto, cada una con su ranura de 4 KiB en el montón.
const EN_VUELO: usize = 4;
const RANURA: u64 = 4096;
const AVISOS: usize = 4;
const BYTES_AVISO: usize = 8192;
const COLAS: usize = 8;
const CUOTA_US: u32 = 30_000;

enum Estado {
    Marcha,
    Apagada,
    Suspendida,
    Rota(String),
}

struct Cola {
    prioridad: u8,
    siguiente: u64,
}

struct Trabajo {
    cola: u32,
    secuencia: u64,
    operacion: u32,
    ranura: Vec<u32>,
}

/// Lo que un contexto tiene mientras el firmware lo conoce.
struct EnFirmware {
    id: u32,
    canal: Canal,
    primera: u32,
    columnas: u32,
    /// Cuándo contestó por última vez, con órdenes en vuelo.
    avance: i64,
}

struct ContextoNpu {
    columnas: u32,
    monton: Option<Monton>,
    /// Desplazamientos de las ranuras de órdenes en el montón.
    ranuras: Vec<u64>,
    buferes: BTreeMap<u32, Bufer>,
    colas: BTreeMap<u32, Cola>,
    /// Configuración y función de cada unidad.
    unidades: BTreeMap<u32, (u64, u8)>,
    firmware: Option<EnFirmware>,
    espera: VecDeque<Trabajo>,
    /// Por identificador de mensaje: el trabajo y su ranura.
    en_vuelo: BTreeMap<u32, (Trabajo, usize)>,
    ultimo_bufer: u32,
    ultima_cola: u32,
}

impl ContextoNpu {
    fn trabajos(&self) -> usize {
        self.espera.len() + self.en_vuelo.len()
    }

    fn sincronizar(&self) {
        for b in self.buferes.values() {
            b.sincronizar(self.monton.as_ref());
        }
    }
}

struct Npu {
    aparato: Aparato,
    chip: &'static Chip,
    barras: Barras,
    dma: Dma,
    vectores: Vectores,
    imagen: Option<psp::Imagen>,
    archivo: &'static str,
    version: (u32, u32, u32, u32),
    protocolo: (u32, u32),
    rasgos: u32,
    gestion: Option<Canal>,
    avisos: Coherente,
    /// Identificador de mensaje de cada búfer de avisos anotado.
    anotados: BTreeMap<u32, usize>,
    total_columnas: u32,
    filas: u32,
    relojes: (u32, u32),
    contextos: BTreeMap<u32, ContextoNpu>,
    ultimo_contexto: u32,
    estado: Estado,
    diario: Diario,
    sucesos: Vec<Suceso>,
    plazo_ocio: i64,
    plazo_vigilia: i64,
    recuperaciones: u32,
    primera_recuperacion: i64,
    hechos: u64,
    fallidos: u64,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, avisos, firmware, mut diario, dato, .. } = contexto;
    let aparato = aparato.pci()?;
    Capacidades::de(&aparato).despertar()?;
    let revision = aparato.config_leer(0x08, 1).con("leer la revisión PCI")? as u8;
    let chip: &'static Chip = match (dato, revision) {
        (0, _) => &chips::NPU1,
        (_, 0x10) => &chips::NPU4,
        (_, 0x11) => &chips::NPU5,
        (_, 0x20) => &chips::NPU6,
        _ => return Err(Fallo::no_soportado(&format!("la NPU 1022:17f0 de revisión {:#04x}", revision))),
    };
    aparato.bus_maestro(true).con("AparatoBusMaestro")?;
    let barras = Barras::nuevas(&aparato, chip)?;
    let dma = Dma::nuevo(&aparato, 64)?;
    let vectores = Vectores::pedir(&aparato, &avisos, 0, VECTORES, 1)?;
    diario.anotar(format!("NPU de AMD {}: {} interrupciones por {}", chip.nombre, vectores.cantidad(), vectores.nombre()));
    let memoria_avisos = dma.coherente(AVISOS * BYTES_AVISO)?;

    let mut npu = Npu {
        aparato,
        chip,
        barras,
        dma,
        vectores,
        imagen: None,
        archivo: chip.firmware[0],
        version: (0, 0, 0, 0),
        protocolo: (0, 0),
        rasgos: 0,
        gestion: None,
        avisos: memoria_avisos,
        anotados: BTreeMap::new(),
        total_columnas: 0,
        filas: 0,
        relojes: (0, 0),
        contextos: BTreeMap::new(),
        ultimo_contexto: 0,
        estado: Estado::Apagada,
        diario,
        sucesos: Vec::new(),
        plazo_ocio: i64::MAX,
        plazo_vigilia: i64::MAX,
        recuperaciones: 0,
        primera_recuperacion: 0,
        hechos: 0,
        fallidos: 0,
    };
    // El firmware de protocolo más nuevo primero; si habla una versión que no se
    // conoce, el otro.
    let mut ultimo = Fallo::nuevo(Causa::FaltaFirmware, format!("falta {} en /usr/lib/firmware", chip.firmware[0]));
    for archivo in chip.firmware {
        let bytes = match firmware.leer(archivo) {
            Ok(b) => b,
            Err(f) => {
                npu.diario.anotar(format!("{}", f));
                ultimo = f;
                continue;
            }
        };
        npu.imagen = Some(psp::Imagen::nueva(&npu.aparato, &npu.dma, &bytes)?);
        npu.archivo = archivo;
        match npu.encender() {
            Ok(()) => return Ok(Box::new(npu)),
            Err(f) if f.causa == Causa::NoSoportado => {
                npu.diario.avisar(format!("{}: {}", archivo, f));
                ultimo = f;
            }
            Err(f) => return Err(f.en(archivo)),
        }
    }
    Err(ultimo)
}

/// Manda un pedido por un canal y espera su respuesta. Las demás que lleguen
/// quedan en `otras`.
fn pedir_en(
    canal: &mut Canal,
    barras: &Barras,
    chip: &Chip,
    operacion: u32,
    cuerpo: &[u32],
    otras: &mut Vec<Mensaje>,
) -> Result<Mensaje, Fallo> {
    let donde = format!("pedido {:#x} al firmware", operacion);
    let id = canal.enviar(barras, chip, operacion, cuerpo).map_err(|f| f.en(&donde))?;
    let mut hallada = None;
    let mut fallo = None;
    espera::hasta(PLAZO_PEDIDO, || loop {
        match canal.recibir(barras, chip) {
            Ok(Some(m)) if m.id == id => {
                hallada = Some(m);
                break true;
            }
            Ok(Some(m)) => otras.push(m),
            Ok(None) => break false,
            Err(f) => {
                fallo = Some(f);
                break true;
            }
        }
    });
    canal.reconocer(barras, chip);
    if let Some(f) = fallo {
        return Err(f.en(&donde));
    }
    hallada.ok_or_else(|| Fallo::plazo(&donde))
}

fn estado(m: &Mensaje) -> Result<(), Fallo> {
    match m.palabra(0) {
        0 => Ok(()),
        e => Err(Fallo::nuevo(
            Causa::Rechazado,
            format!("el firmware contestó {:#x} ({}) al pedido {:#x}", e, mensajes::nombre_estado(e), m.operacion),
        )),
    }
}

/// El nombre de un error del arreglo, según la casilla y el evento.
fn categoria(fila: u8, modulo: u32, evento: u8) -> &'static str {
    match (modulo, fila, evento) {
        (0, 1, 130 | 132) | (0, _, 88 | 90) | (1, _, 62 | 64) => "memoria (ECC)",
        (0, 1, 133 | 134) | (0, _, 97..=100) | (2, _, 72 | 73) => "DMA",
        (0, 1, 135..=137) | (1, _, 56 | 57 | 71) | (2, _, 65 | 66) => "flujo entre casillas",
        (0, 1, 138) | (1, _, 58 | 72) | (2, _, 64 | 67..=71) => "bus",
        (0, 1, 139) | (0, _, 101) | (1, _, 67) | (2, _, 74) => "candado",
        (0, _, 91..=96) => "paridad",
        (1, _, 55 | 60 | 65 | 66) => "acceso inválido",
        (1, _, 59 | 70) => "instrucción inválida",
        _ => "desconocido",
    }
}

impl Npu {
    fn trabajos(&self) -> usize {
        self.contextos.values().map(ContextoNpu::trabajos).sum()
    }

    fn novedad_fallo(&mut self, texto: String) {
        self.diario.avisar(texto.clone());
        self.sucesos.push(Suceso { parte: PARTE, que: Novedad::Fallo(texto) });
    }

    fn terminar(&mut self, contexto: u32, t: &Trabajo, error: Option<String>) {
        match &error {
            None => self.hechos += 1,
            Some(e) => {
                self.fallidos += 1;
                self.diario.anotar(format!("trabajo {} del contexto {}: {}", t.secuencia, contexto, e));
            }
        }
        self.sucesos.push(Suceso {
            parte: PARTE,
            que: Novedad::Acelerador(SucesoAcelerador { contexto, cola: t.cola, secuencia: t.secuencia, error }),
        });
    }

    // --- Arrancar y parar -----------------------------------------------------------------------

    fn gestion(&mut self, operacion: u32, cuerpo: &[u32]) -> Result<Mensaje, Fallo> {
        let mut otras = Vec::new();
        let canal = self.gestion.as_mut().ok_or_else(|| Fallo::nuevo(Causa::Ausente, "el firmware no está en marcha"))?;
        let hecho = pedir_en(canal, &self.barras, self.chip, operacion, cuerpo, &mut otras);
        for m in otras {
            self.aviso(m);
        }
        let m = hecho?;
        estado(&m)?;
        Ok(m)
    }

    fn encender(&mut self) -> Result<(), Fallo> {
        match &self.estado {
            Estado::Marcha => return Ok(()),
            Estado::Rota(t) => return Err(Fallo::nuevo(Causa::Ausente, format!("la NPU quedó fuera de servicio: {}", t))),
            Estado::Suspendida => return Err(Fallo::nuevo(Causa::Suspendido, "la NPU está suspendida")),
            Estado::Apagada => {}
        }
        let hecho = self.encender_pasos();
        match hecho {
            Ok(()) => {
                self.estado = Estado::Marcha;
                self.plazo_ocio = monotonico().saturating_add(OCIO_NS);
            }
            Err(_) => self.cortar(),
        }
        hecho
    }

    fn encender_pasos(&mut self) -> Result<(), Fallo> {
        psp::encender(&self.barras, self.chip)?;
        self.barras.bar(self.chip.bar_sram)?.escribir32(self.chip.vivo, 0);
        let imagen = self.imagen.as_ref().ok_or_else(|| Fallo::nuevo(Causa::FaltaFirmware, "no hay firmware cargado"))?;
        psp::arrancar(&self.barras, self.chip, imagen)?;
        self.abrir_gestion()?;
        self.configurar_firmware()?;
        self.anotados.clear();
        for n in 0..AVISOS {
            self.anotar_aviso(n)?;
        }
        Ok(())
    }

    fn abrir_gestion(&mut self) -> Result<(), Fallo> {
        let sram = self.barras.bar(self.chip.bar_sram)?;
        let mut direccion = 0;
        espera::exigir("la señal de vida del firmware", PLAZO_PEDIDO, || {
            direccion = sram.leer32(self.chip.vivo);
            direccion != 0 && direccion != u32::MAX
        })?;
        let en = direccion
            .checked_sub(self.chip.base_sram)
            .map(|d| d as usize)
            .filter(|d| d % 4 == 0 && d.saturating_add(64) <= sram.largo())
            .ok_or_else(|| Fallo::protocolo(format!("el firmware describe su buzón en {:#x}, fuera del SRAM", direccion)))?;
        let d: [u32; 12] = core::array::from_fn(|i| sram.leer32(en + i * 4));
        sram.escribir32(self.chip.vivo, 0);
        if d[8] != MAGIA_GESTION {
            return Err(Fallo::protocolo(format!("el buzón de gestión trae la marca {:#010x}", d[8])));
        }
        self.protocolo = (d[10], d[11]);
        let mut rasgos = None;
        for &(mayor, menor, trae) in self.chip.protocolos {
            if mayor == d[10] && d[11] >= menor {
                rasgos = Some(rasgos.unwrap_or(0) | trae);
            }
        }
        self.rasgos = rasgos.ok_or_else(|| Fallo::no_soportado(&format!("el protocolo de firmware {}.{}", d[10], d[11])))?;
        if d[9] >= self.vectores.cantidad() {
            return Err(Fallo::protocolo(format!("el buzón de gestión avisa por el vector {}, que no hay", d[9])));
        }
        let pedidos = Anillo { cabeza: d[1], cola: d[0], inicio: d[2], bytes: d[3] };
        let respuestas = Anillo { cabeza: d[5], cola: d[4], inicio: d[6], bytes: d[7] };
        self.gestion = Some(Canal::nuevo(&self.barras, self.chip, pedidos, respuestas)?);
        Ok(())
    }

    fn ajustes(&mut self) -> Result<(), Fallo> {
        for a in self.chip.arranque {
            if a.sin_interrupcion && self.rasgos & INTERRUMPIR != 0 {
                continue;
            }
            self.gestion(mensajes::AJUSTAR, &mensajes::ajustar(a.tipo, a.valor))
                .map_err(|f| f.en(&format!("ajuste {} del firmware", a.tipo)))?;
        }
        Ok(())
    }

    fn ahorro_reloj(&mut self) -> Result<(), Fallo> {
        for &tipo in self.chip.ahorro_reloj {
            self.gestion(mensajes::AJUSTAR, &mensajes::ajustar(tipo, 1)).map_err(|f| f.en("ahorro de reloj"))?;
        }
        Ok(())
    }

    fn configurar_firmware(&mut self) -> Result<(), Fallo> {
        self.ajustes()?;
        self.gestion(mensajes::PASID_GESTION, &[0])?;
        if self.rasgos & PROPIEDADES != 0 {
            self.gestion(mensajes::PROPIEDAD, &mensajes::cuota(CUOTA_US))?;
        }
        // Un primer paso por la suspensión deja el firmware en estado conocido.
        self.gestion(mensajes::SUSPENDER, &[0])?;
        psp::esperar_detenido(&self.barras, self.chip)?;
        self.gestion(mensajes::REANUDAR, &[0])?;
        self.relojes = psp::nivel(&self.barras, self.chip, self.chip.relojes.len().saturating_sub(1))?;
        self.ahorro_reloj()?;
        let v = self.gestion(mensajes::VERSION_FIRMWARE, &[0])?;
        self.version = (v.palabra(1), v.palabra(2), v.palabra(3), v.palabra(4));
        let aie = self.gestion(mensajes::VERSION_AIE, &[0])?;
        let datos = self.gestion(mensajes::DATOS_AIE, &[0])?;
        self.total_columnas = (datos.palabra(3) & 0xffff).min(8);
        self.filas = datos.palabra(4) & 0xffff;
        if self.total_columnas <= self.chip.primera_columna {
            return Err(Fallo::protocolo(format!("el firmware dice tener {} columnas", self.total_columnas)));
        }
        self.diario.anotar(format!(
            "firmware {}.{}.{}.{} (protocolo {}.{}), AIE {}.{}, {} columnas de {} núcleos, {}/{} MHz",
            self.version.0,
            self.version.1,
            self.version.2,
            self.version.3,
            self.protocolo.0,
            self.protocolo.1,
            aie.palabra(1) & 0xffff,
            aie.palabra(1) >> 16,
            self.total_columnas,
            self.filas,
            self.relojes.0,
            self.relojes.1,
        ));
        Ok(())
    }

    fn anotar_aviso(&mut self, n: usize) -> Result<(), Fallo> {
        let en = n * BYTES_AVISO;
        self.avisos.poner_cero(en, BYTES_AVISO);
        self.avisos.vaciar_cache(en, BYTES_AVISO);
        let cuerpo = mensajes::anotar_avisos(self.avisos.bus_en(en), BYTES_AVISO as u32);
        let canal = self.gestion.as_mut().ok_or_else(|| Fallo::nuevo(Causa::Ausente, "el firmware no está en marcha"))?;
        let id = canal.enviar(&self.barras, self.chip, mensajes::ANOTAR_AVISOS, &cuerpo)?;
        self.anotados.insert(id, n);
        Ok(())
    }

    /// Sin hablar con el firmware: se suelta lo del PSP y se corta la
    /// alimentación.
    fn cortar(&mut self) {
        self.gestion = None;
        self.anotados.clear();
        for c in self.contextos.values_mut() {
            c.firmware = None;
        }
        if let Err(f) = psp::soltar(&self.barras, self.chip) {
            self.diario.anotar(format!("{}", f));
        }
        if let Err(f) = psp::apagar(&self.barras, self.chip) {
            self.diario.avisar(format!("{}", f));
        }
        self.estado = Estado::Apagada;
        self.plazo_ocio = i64::MAX;
        self.plazo_vigilia = i64::MAX;
    }

    /// Apagado en orden: contextos, firmware, PSP, relojes y alimentación.
    fn apagar(&mut self) -> Result<(), Fallo> {
        if !matches!(self.estado, Estado::Marcha) {
            return Ok(());
        }
        let abiertos: Vec<u32> = self.contextos.iter().filter(|(_, c)| c.firmware.is_some()).map(|(n, _)| *n).collect();
        for c in abiertos {
            self.cerrar_en_firmware(c)?;
        }
        let detenido = self
            .ahorro_reloj()
            .and_then(|()| self.gestion(mensajes::SUSPENDER, &[0]).map(|_| ()))
            .and_then(|()| psp::esperar_detenido(&self.barras, self.chip))
            .and_then(|()| psp::nivel(&self.barras, self.chip, 0).map(|_| ()));
        self.cortar();
        detenido.map_err(|f| f.en("apagar la NPU"))
    }

    /// El firmware dejó de obedecer: se pierde lo en curso y se arranca de cero
    /// cuando haga falta.
    fn recuperar(&mut self, motivo: &str) {
        self.novedad_fallo(format!("se reinicia la NPU: {}", motivo));
        let todos: Vec<u32> = self.contextos.keys().copied().collect();
        for c in todos {
            self.fallar(c, None, motivo);
        }
        self.cortar();
        let ahora = monotonico();
        if ahora.saturating_sub(self.primera_recuperacion) > 60 * SEGUNDO {
            self.primera_recuperacion = ahora;
            self.recuperaciones = 0;
        }
        self.recuperaciones += 1;
        if self.recuperaciones > RECUPERACIONES {
            let texto = format!("se reinició {} veces en un minuto", RECUPERACIONES);
            self.novedad_fallo(format!("la NPU quedó fuera de servicio: {}", texto));
            self.estado = Estado::Rota(texto);
        }
    }

    // --- Contextos en el firmware ---------------------------------------------------------------

    /// Las columnas donde ponerlo: la partición con menos contextos encima.
    fn elegir_columnas(&self, pedidas: u32) -> (u32, u32, u32) {
        if self.rasgos & SOLO_TEMPORAL != 0 {
            return (0, self.total_columnas, self.total_columnas.saturating_sub(pedidas));
        }
        let primera = self.chip.primera_columna;
        let ancho = if self.chip.alinea_columnas { pedidas } else { 1 };
        let ultima = self.total_columnas.saturating_sub(pedidas);
        let carga = |desde: u32| {
            self.contextos
                .values()
                .filter_map(|c| c.firmware.as_ref())
                .filter(|f| f.primera < desde + pedidas && desde < f.primera + f.columnas)
                .count()
        };
        let desde = (primera..=ultima).filter(|d| d % ancho.max(1) == 0).min_by_key(|d| carga(*d)).unwrap_or(0);
        (desde, pedidas, 0)
    }

    fn abrir_en_firmware(&mut self, contexto: u32) -> Result<(), Fallo> {
        self.encender()?;
        let c = self.contextos.get(&contexto).ok_or_else(sin_contexto)?;
        if c.firmware.is_some() {
            return Ok(());
        }
        let prioridad = c.colas.values().map(|q| q.prioridad).max().unwrap_or(0);
        // El firmware: 1 tiempo real, 2 alta, 3 normal, 4 baja. Sin
        // interrupción de trabajos solo admite alta.
        let prioridad = match prioridad {
            _ if self.rasgos & INTERRUMPIR == 0 => 2,
            1 => 4,
            3 => 2,
            4.. => 1,
            _ => 3,
        };
        let (primera, columnas, sobran) = self.elegir_columnas(c.columnas);
        let r = self.gestion(mensajes::CREAR_CONTEXTO, &mensajes::crear_contexto(primera, columnas, sobran, prioridad))?;
        let id = r.palabra(1);
        let vector = r.palabra(2) & 0xffff;
        let pedidos = Anillo { cabeza: r.palabra(3), cola: r.palabra(4), inicio: r.palabra(5), bytes: r.palabra(6) };
        let respuestas = Anillo { cabeza: r.palabra(7), cola: r.palabra(8), inicio: r.palabra(9), bytes: r.palabra(10) };
        let canal = if vector < self.vectores.cantidad() {
            Canal::nuevo(&self.barras, self.chip, pedidos, respuestas)
        } else {
            Err(Fallo::protocolo(format!("el contexto avisa por el vector {}, que no hay", vector)))
        };
        let hecho = canal.and_then(|canal| -> Result<(), Fallo> {
            let c = self.contextos.get_mut(&contexto).ok_or_else(sin_contexto)?;
            c.firmware = Some(EnFirmware { id, canal, primera, columnas, avance: monotonico() });
            self.preparar(contexto, id)
        });
        if let Err(f) = hecho {
            if let Some(c) = self.contextos.get_mut(&contexto) {
                c.firmware = None;
            }
            if let Err(g) = self.gestion(mensajes::DESTRUIR_CONTEXTO, &[id]) {
                self.diario.avisar(format!("{}", g));
            }
            return Err(f.en("crear el contexto en el firmware"));
        }
        Ok(())
    }

    /// Le mapea su montón y le configura sus unidades.
    fn preparar(&mut self, contexto: u32, id: u32) -> Result<(), Fallo> {
        let c = self.contextos.get(&contexto).ok_or_else(sin_contexto)?;
        let monton = c.monton.as_ref().ok_or_else(|| Fallo::nuevo(Causa::Argumento, "el contexto no tiene nada en su montón"))?;
        let bus = monton.bus();
        self.gestion(mensajes::MAPEAR_MONTON, &mensajes::mapear_monton(id, bus, MONTON_BYTES))?;
        let c = self.contextos.get_mut(&contexto).ok_or_else(sin_contexto)?;
        if c.unidades.is_empty() {
            return Ok(());
        }
        // El firmware numera las unidades por su posición.
        if c.unidades.keys().enumerate().any(|(i, n)| *n != i as u32) {
            return Err(Fallo::nuevo(Causa::Argumento, "las unidades del contexto no están numeradas desde 0 sin huecos"));
        }
        let lista: Vec<(u64, u8)> = c.unidades.values().copied().collect();
        let f = c.firmware.as_mut().ok_or_else(sin_contexto)?;
        let mut otras = Vec::new();
        let r = pedir_en(
            &mut f.canal,
            &self.barras,
            self.chip,
            mensajes::CONFIGURAR_UNIDADES,
            &mensajes::configurar_unidades(&lista),
            &mut otras,
        )?;
        estado(&r)
    }

    /// Destruye el contexto en el firmware y da por perdido lo que tuviera en
    /// vuelo.
    fn cerrar_en_firmware(&mut self, contexto: u32) -> Result<(), Fallo> {
        let Some(c) = self.contextos.get_mut(&contexto) else { return Ok(()) };
        let Some(f) = c.firmware.take() else { return Ok(()) };
        let en_vuelo = core::mem::take(&mut c.en_vuelo);
        let hecho = self.gestion(mensajes::DESTRUIR_CONTEXTO, &[f.id]).map(|_| ());
        for (t, _) in en_vuelo.values() {
            self.terminar(contexto, t, Some(String::from("el contexto se cerró con la orden en curso")));
        }
        hecho.map_err(|f| f.en("destruir el contexto en el firmware"))
    }

    /// Cierra un contexto colgado o averiado; se vuelve a crear con lo siguiente.
    fn sacar(&mut self, contexto: u32, motivo: &str) {
        self.novedad_fallo(format!("contexto {}: {}", contexto, motivo));
        if let Err(f) = self.cerrar_en_firmware(contexto) {
            self.recuperar(&format!("{}", f));
        }
    }

    /// Falla lo que espera y lo que está en vuelo (de una cola, o de todas).
    fn fallar(&mut self, contexto: u32, cola: Option<u32>, motivo: &str) {
        let Some(c) = self.contextos.get_mut(&contexto) else { return };
        let es = |t: &Trabajo| cola.is_none_or(|q| t.cola == q);
        let (fuera, quedan): (VecDeque<Trabajo>, VecDeque<Trabajo>) = core::mem::take(&mut c.espera).into_iter().partition(|t| es(t));
        c.espera = quedan;
        let ids: Vec<u32> = c.en_vuelo.iter().filter(|(_, (t, _))| es(t)).map(|(n, _)| *n).collect();
        let en_vuelo: Vec<Trabajo> = ids.iter().filter_map(|n| c.en_vuelo.remove(n)).map(|(t, _)| t).collect();
        for t in fuera.iter().chain(&en_vuelo) {
            self.terminar(contexto, t, Some(String::from(motivo)));
        }
    }

    // --- Órdenes en curso -----------------------------------------------------------------------

    /// Manda al firmware lo que espera, mientras haya ranuras libres.
    fn despachar(&mut self, contexto: u32) {
        if self.contextos.get(&contexto).is_none_or(|c| c.espera.is_empty() || c.en_vuelo.len() >= EN_VUELO) {
            return;
        }
        if let Err(f) = self.abrir_en_firmware(contexto) {
            self.diario.avisar(format!("{}", f));
            self.fallar(contexto, None, &format!("{}", f));
            return;
        }
        let npu = self.rasgos & ORDEN_NPU != 0;
        loop {
            let Some(c) = self.contextos.get_mut(&contexto) else { return };
            let ocupadas: Vec<usize> = c.en_vuelo.values().map(|(_, r)| *r).collect();
            let Some(ranura) = (0..EN_VUELO).find(|r| !ocupadas.contains(r)) else { return };
            // La de la cola de más prioridad; a igual prioridad, la más antigua.
            let mut mejor: Option<(usize, u8)> = None;
            for (i, t) in c.espera.iter().enumerate() {
                let p = c.colas.get(&t.cola).map_or(0, |q| q.prioridad);
                if mejor.is_none_or(|(_, m)| p > m) {
                    mejor = Some((i, p));
                }
            }
            let Some(t) = mejor.and_then(|(i, _)| c.espera.remove(i)) else { return };
            c.sincronizar();
            let (Some(monton), Some(f), Some(&donde)) = (c.monton.as_ref(), c.firmware.as_mut(), c.ranuras.get(ranura)) else {
                c.espera.push_front(t);
                return;
            };
            monton.escribir(donde, &t.ranura);
            let pedido = mensajes::cadena(MONTON_BASE + donde, (t.ranura.len() * 4) as u32, npu);
            match f.canal.enviar(&self.barras, self.chip, t.operacion, &pedido) {
                Ok(id) => {
                    if c.en_vuelo.is_empty() {
                        f.avance = monotonico();
                    }
                    c.en_vuelo.insert(id, (t, ranura));
                    self.plazo_ocio = i64::MAX;
                    if self.plazo_vigilia == i64::MAX {
                        self.plazo_vigilia = monotonico().saturating_add(VIGILIA_NS);
                    }
                }
                Err(e) => {
                    let texto = format!("{}", e);
                    self.terminar(contexto, &t, Some(texto.clone()));
                    self.sacar(contexto, &texto);
                    return;
                }
            }
        }
    }

    /// Una respuesta en el canal de un contexto.
    fn respuesta(&mut self, contexto: u32, m: &Mensaje) {
        let Some(c) = self.contextos.get_mut(&contexto) else { return };
        let Some((t, _)) = c.en_vuelo.remove(&m.id) else { return };
        if let Some(f) = c.firmware.as_mut() {
            f.avance = monotonico();
        }
        c.sincronizar();
        // Estado, orden de la cadena que falló y su estado.
        let error = (m.palabra(0) != 0).then(|| {
            let e = if m.palabra(2) != 0 { m.palabra(2) } else { m.palabra(0) };
            format!("{} (estado {:#x})", mensajes::nombre_estado(e), e)
        });
        self.terminar(contexto, &t, error);
    }

    /// Un mensaje del canal de gestión que no se esperaba: un error del arreglo.
    fn aviso(&mut self, m: Mensaje) {
        let Some(n) = self.anotados.remove(&m.id) else {
            self.diario.avisar(format!("el firmware mandó el mensaje {:#x} sin que se le pidiera", m.operacion));
            return;
        };
        if m.palabra(0) != 0 {
            self.diario.avisar(format!("el aviso de errores volvió con estado {:#x}", m.palabra(0)));
            return;
        }
        let en = n * BYTES_AVISO;
        self.avisos.vaciar_cache(en, BYTES_AVISO);
        let cuantos = (self.avisos.leer32(en) as usize).min((BYTES_AVISO - 12) / 12);
        let mut columnas = 0u32;
        for i in 0..cuantos {
            let e = en + 12 + i * 12;
            let donde = self.avisos.leer32(e);
            let (fila, columna) = (donde as u8, (donde >> 8) as u8);
            let modulo = self.avisos.leer32(e + 4);
            let evento = self.avisos.leer32(e + 8) as u8;
            self.diario.avisar(format!(
                "error del arreglo en la fila {}, columna {}: {} (módulo {}, evento {})",
                fila,
                columna,
                categoria(fila, modulo, evento),
                modulo,
                evento
            ));
            if columna < 32 {
                columnas |= 1 << columna;
            }
        }
        if m.palabra(1) == 1 {
            self.diario.avisar("el firmware avisa de una excepción propia");
        }
        let tocados: Vec<u32> = self
            .contextos
            .iter()
            .filter(|(_, c)| {
                !c.en_vuelo.is_empty()
                    && c.firmware.as_ref().is_some_and(|f| (f.primera..f.primera + f.columnas).any(|x| columnas & 1 << x.min(31) != 0))
            })
            .map(|(n, _)| *n)
            .collect();
        for c in tocados {
            self.sacar(c, "error del arreglo en sus columnas");
        }
        if self.gestion.is_some()
            && let Err(f) = self.anotar_aviso(n)
        {
            self.diario.avisar(format!("no se volvió a anotar el aviso de errores: {}", f));
        }
    }

    /// Vacía todos los canales.
    fn procesar(&mut self) {
        if !matches!(self.estado, Estado::Marcha) {
            return;
        }
        let mut avisos = Vec::new();
        let mut respuestas = Vec::new();
        let mut roto = None;
        if let Some(canal) = self.gestion.as_mut() {
            for _ in 0..4 {
                loop {
                    match canal.recibir(&self.barras, self.chip) {
                        Ok(Some(m)) => avisos.push(m),
                        Ok(None) => break,
                        Err(f) => {
                            roto = Some(format!("canal de gestión: {}", f));
                            break;
                        }
                    }
                }
                if roto.is_some() || !canal.reconocer(&self.barras, self.chip) {
                    break;
                }
            }
        }
        let mut averiados = Vec::new();
        for (&n, c) in self.contextos.iter_mut() {
            let Some(f) = c.firmware.as_mut() else { continue };
            for _ in 0..4 {
                let mut mal = false;
                loop {
                    match f.canal.recibir(&self.barras, self.chip) {
                        Ok(Some(m)) => respuestas.push((n, m)),
                        Ok(None) => break,
                        Err(e) => {
                            averiados.push((n, format!("{}", e)));
                            mal = true;
                            break;
                        }
                    }
                }
                if mal || !f.canal.reconocer(&self.barras, self.chip) {
                    break;
                }
            }
        }
        for (n, m) in respuestas {
            self.respuesta(n, &m);
        }
        for m in avisos {
            self.aviso(m);
        }
        for (n, motivo) in averiados {
            self.sacar(n, &motivo);
        }
        if let Some(motivo) = roto {
            return self.recuperar(&motivo);
        }
        let ids: Vec<u32> = self.contextos.keys().copied().collect();
        for n in ids {
            self.despachar(n);
        }
        if self.trabajos() == 0 && matches!(self.estado, Estado::Marcha) {
            self.plazo_vigilia = i64::MAX;
            if self.plazo_ocio == i64::MAX {
                self.plazo_ocio = monotonico().saturating_add(OCIO_NS);
            }
        }
    }

    fn vigilar(&mut self) {
        // Por si se perdió una interrupción.
        self.procesar();
        let ahora = monotonico();
        let colgados: Vec<u32> = self
            .contextos
            .iter()
            .filter(|(_, c)| !c.en_vuelo.is_empty() && c.firmware.as_ref().is_some_and(|f| ahora.saturating_sub(f.avance) > CUELGUE_NS))
            .map(|(n, _)| *n)
            .collect();
        for c in colgados {
            self.sacar(c, "una orden no termina (venció su plazo)");
            self.despachar(c);
        }
        self.plazo_vigilia = if self.trabajos() == 0 { i64::MAX } else { ahora.saturating_add(VIGILIA_NS) };
    }

    // --- Pedidos del cliente --------------------------------------------------------------------

    fn columnas_maximas(&self) -> u32 {
        self.total_columnas.saturating_sub(self.chip.primera_columna)
    }

    fn crear_contexto(&mut self, columnas: u32) -> Result<u32, Fallo> {
        if let Estado::Rota(t) = &self.estado {
            return Err(Fallo::nuevo(Causa::Ausente, format!("la NPU quedó fuera de servicio: {}", t)));
        }
        let maximo = self.columnas_maximas();
        let potencia = !self.chip.alinea_columnas || columnas.is_power_of_two();
        if columnas == 0 || columnas > maximo || !potencia {
            return Err(Fallo::nuevo(
                Causa::Argumento,
                format!("un contexto de {} columnas (hasta {}; en Strix, potencia de 2)", columnas, maximo),
            ));
        }
        if self.contextos.len() >= self.chip.contextos as usize {
            return Err(Fallo::nuevo(Causa::Lleno, "no quedan contextos"));
        }
        self.ultimo_contexto = self.ultimo_contexto.wrapping_add(1).max(1);
        let n = self.ultimo_contexto;
        self.contextos.insert(n, ContextoNpu {
            columnas,
            monton: None,
            ranuras: Vec::new(),
            buferes: BTreeMap::new(),
            colas: BTreeMap::new(),
            unidades: BTreeMap::new(),
            firmware: None,
            espera: VecDeque::new(),
            en_vuelo: BTreeMap::new(),
            ultimo_bufer: 0,
            ultima_cola: 0,
        });
        Ok(n)
    }

    fn destruir_contexto(&mut self, contexto: u32) -> Result<(), Fallo> {
        if !self.contextos.contains_key(&contexto) {
            return Err(sin_contexto());
        }
        self.fallar(contexto, None, "el contexto se destruyó");
        let cerrado = self.cerrar_en_firmware(contexto);
        // La memoria se suelta cuando el firmware ya no la usa: si no contestó,
        // primero se corta.
        if let Err(f) = cerrado {
            self.recuperar(&format!("{}", f));
        }
        self.contextos.remove(&contexto);
        Ok(())
    }

    /// El montón del contexto con sus ranuras de órdenes, creado al hacer falta.
    fn monton(&mut self, contexto: u32) -> Result<&mut Monton, Fallo> {
        let c = self.contextos.get_mut(&contexto).ok_or_else(sin_contexto)?;
        if c.monton.is_none() {
            let mut m = Monton::nuevo(&self.dma)?;
            for _ in 0..EN_VUELO {
                c.ranuras.push(m.tomar(RANURA)?);
            }
            c.monton = Some(m);
        }
        c.monton.as_mut().ok_or_else(sin_contexto)
    }

    fn reservar(&mut self, contexto: u32, bytes: u64, zona: ZonaAcelerador) -> Result<Respuesta, Fallo> {
        let bytes = bytes
            .checked_next_multiple_of(PAGINA)
            .filter(|b| (PAGINA..=1 << 30).contains(b))
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("un búfer de {} bytes", bytes)))?;
        let (bufer, direccion, memoria) = if zona == ZonaAcelerador::Programa {
            let m = self.monton(contexto)?;
            let desde = m.tomar(bytes)?;
            m.mem.poner_cero(m.desde + desde as usize, bytes as usize);
            match memoria::rebanada(m.mem.memoria(), m.desde as u64 + desde, bytes) {
                Ok(r) => (Bufer::Programa { desde, bytes }, MONTON_BASE + desde, r),
                Err(f) => {
                    m.soltar(desde);
                    return Err(f);
                }
            }
        } else {
            if !self.contextos.contains_key(&contexto) {
                return Err(sin_contexto());
            }
            let m = self.dma.coherente(bytes as usize)?;
            let cliente = memoria::rebanada(m.memoria(), 0, bytes)?;
            let bus = m.bus();
            (Bufer::Datos(m), bus, cliente)
        };
        let c = self.contextos.get_mut(&contexto).ok_or_else(sin_contexto)?;
        bufer.sincronizar(c.monton.as_ref());
        c.ultimo_bufer = c.ultimo_bufer.wrapping_add(1).max(1);
        let n = c.ultimo_bufer;
        c.buferes.insert(n, bufer);
        Ok(Respuesta::Memoria { bufer: n, direccion, memoria })
    }

    fn liberar(&mut self, contexto: u32, bufer: u32) -> Result<(), Fallo> {
        let c = self.contextos.get_mut(&contexto).ok_or_else(sin_contexto)?;
        if c.trabajos() > 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, "el contexto tiene trabajos en curso que pueden usar ese búfer"));
        }
        match c.buferes.remove(&bufer).ok_or_else(sin_bufer)? {
            Bufer::Datos(_) => {}
            Bufer::Programa { desde, .. } => {
                if let Some(m) = c.monton.as_mut() {
                    m.soltar(desde);
                }
            }
        }
        Ok(())
    }

    fn crear_cola(&mut self, contexto: u32, prioridad: u8) -> Result<u32, Fallo> {
        let c = self.contextos.get_mut(&contexto).ok_or_else(sin_contexto)?;
        if c.colas.len() >= COLAS {
            return Err(Fallo::nuevo(Causa::Lleno, "no quedan colas en el contexto"));
        }
        c.ultima_cola = c.ultima_cola.wrapping_add(1).max(1);
        let n = c.ultima_cola;
        c.colas.insert(n, Cola { prioridad, siguiente: 1 });
        Ok(n)
    }

    fn cancelar(&mut self, contexto: u32, cola: u32, motivo: &str) -> Result<(), Fallo> {
        let c = self.contextos.get(&contexto).ok_or_else(sin_contexto)?;
        if !c.colas.contains_key(&cola) {
            return Err(sin_cola());
        }
        let en_vuelo = c.en_vuelo.values().any(|(t, _)| t.cola == cola);
        self.fallar(contexto, Some(cola), motivo);
        if en_vuelo {
            // Solo se para destruyendo el contexto en el firmware.
            if let Err(f) = self.cerrar_en_firmware(contexto) {
                self.recuperar(&format!("{}", f));
            }
        }
        self.despachar(contexto);
        Ok(())
    }

    fn configurar_unidad(&mut self, contexto: u32, unidad: u32, direccion: u64, funcion: u8) -> Result<(), Fallo> {
        let c = self.contextos.get_mut(&contexto).ok_or_else(sin_contexto)?;
        if unidad as usize >= mensajes::UNIDADES_MAXIMAS {
            return Err(Fallo::nuevo(Causa::Argumento, format!("la unidad {} (hay hasta {})", unidad, mensajes::UNIDADES_MAXIMAS)));
        }
        if !en_monton(direccion, 1) || direccion % ALINEACION_MONTON != 0 {
            return Err(Fallo::nuevo(Causa::Argumento, format!("la configuración en {:#x} no es un búfer de la zona de programa", direccion)));
        }
        if c.trabajos() > 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, "no se configuran unidades con trabajos en curso"));
        }
        c.unidades.insert(unidad, (direccion, funcion));
        // El firmware no admite reconfigurar: se vuelve a crear con lo nuevo.
        if c.firmware.is_some()
            && let Err(f) = self.cerrar_en_firmware(contexto)
        {
            self.recuperar(&format!("{}", f));
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn ejecutar(
        &mut self,
        contexto: u32,
        cola: u32,
        unidad: u32,
        programa: Option<(u64, u32)>,
        argumentos: &[u32],
    ) -> Result<u64, Fallo> {
        let c = self.contextos.get(&contexto).ok_or_else(sin_contexto)?;
        if !c.colas.contains_key(&cola) {
            return Err(sin_cola());
        }
        if !c.unidades.contains_key(&unidad) {
            return Err(Fallo::nuevo(Causa::Argumento, format!("la unidad {} no está configurada en el contexto", unidad)));
        }
        if let Some((d, b)) = programa
            && !en_monton(d, u64::from(b))
        {
            return Err(Fallo::nuevo(Causa::Argumento, format!("el programa en {:#x}+{:#x} no está en la zona de programa", d, b)));
        }
        self.encender()?;
        let npu = self.rasgos & ORDEN_NPU != 0;
        let orden = OrdenFirmware { unidad, programa, argumentos };
        let (operacion, ranura) = mensajes::ranura(&orden, npu)
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("{} palabras de argumentos son demasiadas", argumentos.len())))?;
        let c = self.contextos.get_mut(&contexto).ok_or_else(sin_contexto)?;
        let q = c.colas.get_mut(&cola).ok_or_else(sin_cola)?;
        let secuencia = q.siguiente;
        q.siguiente += 1;
        c.espera.push_back(Trabajo { cola, secuencia, operacion, ranura });
        self.despachar(contexto);
        Ok(secuencia)
    }

    fn argumentos(&self, contexto: u32, bufer: u32, palabras: u32) -> Result<Vec<u32>, Fallo> {
        if palabras == 0 {
            return Ok(Vec::new());
        }
        let c = self.contextos.get(&contexto).ok_or_else(sin_contexto)?;
        let b = c.buferes.get(&bufer).ok_or_else(sin_bufer)?;
        let n = palabras as usize;
        let cabe = |bytes: u64| n <= mensajes::ARGUMENTOS_DPU && u64::from(palabras) * 4 <= bytes;
        b.sincronizar(c.monton.as_ref());
        match b {
            Bufer::Datos(m) if cabe(m.largo() as u64) => Ok((0..n).map(|i| m.leer32(i * 4)).collect()),
            Bufer::Programa { desde, bytes } if cabe(*bytes) => {
                let m = c.monton.as_ref().ok_or_else(sin_bufer)?;
                Ok((0..n).map(|i| m.mem.leer32(m.desde + *desde as usize + i * 4)).collect())
            }
            _ => Err(Fallo::nuevo(Causa::Argumento, format!("{} palabras de argumentos no caben", palabras))),
        }
    }

    /// `Enviar`: el programa del búfer en la unidad 0, sin argumentos.
    fn enviar(&mut self, contexto: u32, cola: u32, bufer: u32, desplazamiento: u64, largo: u64) -> Result<u64, Fallo> {
        let c = self.contextos.get(&contexto).ok_or_else(sin_contexto)?;
        let Bufer::Programa { desde, bytes } = c.buferes.get(&bufer).ok_or_else(sin_bufer)? else {
            return Err(Fallo::nuevo(Causa::Argumento, "las instrucciones van en un búfer de la zona de programa"));
        };
        if desplazamiento >= *bytes || largo == 0 || largo > *bytes - desplazamiento {
            return Err(Fallo::nuevo(Causa::Argumento, format!("{:#x}+{:#x} se sale del búfer", desplazamiento, largo)));
        }
        let programa = (MONTON_BASE + desde + desplazamiento, largo as u32);
        self.ejecutar(contexto, cola, 0, Some(programa), &[])
    }

    fn info(&self) -> InfoAcelerador {
        let libres = self
            .contextos
            .values()
            .filter_map(|c| c.monton.as_ref())
            .map(Monton::libres)
            .min()
            .unwrap_or(MONTON_BYTES);
        InfoAcelerador {
            nombre: format!("NPU de AMD {}", self.chip.nombre),
            arquitectura: String::from(self.chip.arquitectura),
            firmware: format!("{}.{}.{}.{}", self.version.0, self.version.1, self.version.2, self.version.3),
            memoria_total: MONTON_BYTES,
            memoria_libre: libres,
            contextos_maximos: self.chip.contextos,
            colas_por_contexto: COLAS as u32,
        }
    }
}

fn en_monton(direccion: u64, bytes: u64) -> bool {
    direccion >= MONTON_BASE && direccion.checked_add(bytes).is_some_and(|fin| fin <= MONTON_BASE + MONTON_BYTES)
}

fn sin_contexto() -> Fallo {
    Fallo::nuevo(Causa::Argumento, "no hay un contexto con ese número")
}

fn sin_cola() -> Fallo {
    Fallo::nuevo(Causa::Argumento, "el contexto no tiene esa cola")
}

fn sin_bufer() -> Fallo {
    Fallo::nuevo(Causa::Argumento, "el contexto no tiene ese búfer")
}

impl Comun for Npu {
    fn describir(&self) -> String {
        let estado = match &self.estado {
            Estado::Marcha => format!("en marcha, {}/{} MHz", self.relojes.0, self.relojes.1),
            Estado::Apagada => String::from("apagada por ocio"),
            Estado::Suspendida => String::from("suspendida"),
            Estado::Rota(t) => format!("fuera de servicio: {}", t),
        };
        format!(
            "NPU de AMD {} ({}), {} columnas de {} núcleos\nfirmware {} {}.{}.{}.{}, protocolo {}.{}\n{}\n{} contextos (sin aislar entre sí en memoria), {} trabajos en curso, {} hechos, {} fallidos",
            self.chip.nombre,
            self.chip.arquitectura,
            self.total_columnas,
            self.filas,
            self.archivo,
            self.version.0,
            self.version.1,
            self.version.2,
            self.version.3,
            self.protocolo.0,
            self.protocolo.1,
            estado,
            self.contextos.len(),
            self.trabajos(),
            self.hechos,
            self.fallidos,
        )
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.aparato.config_leer(0x00, 4).map_or(true, |v| v as u32 == u32::MAX)
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        if matches!(self.estado, Estado::Marcha) && self.trabajos() > 0 {
            espera::hasta(2_000_000, || {
                self.procesar();
                self.trabajos() == 0
            });
        }
        let pendientes = self.trabajos();
        if pendientes > 0 {
            notas.push(format!("NPU: {} trabajos se abandonan al suspender", pendientes));
            let todos: Vec<u32> = self.contextos.keys().copied().collect();
            for c in todos {
                self.fallar(c, None, "el sistema se suspendió");
            }
        }
        if let Err(f) = self.apagar() {
            notas.push(format!("NPU: {}", f));
        }
        if !matches!(self.estado, Estado::Rota(_)) {
            self.estado = Estado::Suspendida;
        }
        if let Err(e) = self.aparato.bus_maestro(false) {
            notas.push(format!("NPU: AparatoBusMaestro: {} ({:?})", e.nombre(), e));
        }
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        Capacidades::de(&self.aparato).despertar()?;
        self.aparato.bus_maestro(true).con("AparatoBusMaestro")?;
        if matches!(self.estado, Estado::Suspendida) {
            self.estado = Estado::Apagada;
        }
        // Los contextos se vuelven a crear en el firmware con su primera orden.
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: vec![String::from("NPU apagada hasta la próxima orden")] })
    }
}

impl ControladorPlataforma for Npu {
    fn partes(&self) -> Vec<Parte> {
        vec![Parte { id: PARTE, clase: Clase::Acelerador, nombre: format!("NPU de AMD {}", self.chip.nombre), ruta: String::new() }]
    }

    fn leer(&mut self, parte: IdParte) -> Result<Lectura, Fallo> {
        if parte != PARTE {
            return Err(Fallo::nuevo(Causa::Argumento, "no hay esa parte"));
        }
        Ok(Lectura::Acelerador(self.info()))
    }

    fn ordenar(&mut self, parte: IdParte, orden: Orden) -> Result<Respuesta, Fallo> {
        let Orden::Acelerador(orden) = orden else { return Err(Fallo::no_soportado("esa orden en una NPU")) };
        if parte != PARTE {
            return Err(Fallo::nuevo(Causa::Argumento, "no hay esa parte"));
        }
        match orden {
            OrdenAcelerador::CrearContexto => self.crear_contexto(self.columnas_maximas()).map(Respuesta::Id),
            OrdenAcelerador::CrearContextoColumnas { columnas } => self.crear_contexto(columnas).map(Respuesta::Id),
            OrdenAcelerador::DestruirContexto { contexto } => self.destruir_contexto(contexto).map(|()| Respuesta::Hecho),
            OrdenAcelerador::Reservar { contexto, bytes } => self.reservar(contexto, bytes, ZonaAcelerador::General),
            OrdenAcelerador::ReservarEn { contexto, bytes, zona } => self.reservar(contexto, bytes, zona),
            OrdenAcelerador::Liberar { contexto, bufer } => self.liberar(contexto, bufer).map(|()| Respuesta::Hecho),
            OrdenAcelerador::CrearCola { contexto, prioridad } => self.crear_cola(contexto, prioridad).map(Respuesta::Id),
            OrdenAcelerador::DestruirCola { contexto, cola } => {
                self.cancelar(contexto, cola, "la cola se destruyó")?;
                if let Some(c) = self.contextos.get_mut(&contexto) {
                    c.colas.remove(&cola);
                }
                Ok(Respuesta::Hecho)
            }
            OrdenAcelerador::ConfigurarUnidad { contexto, unidad, configuracion, funcion } => {
                self.configurar_unidad(contexto, unidad, configuracion, funcion).map(|()| Respuesta::Hecho)
            }
            OrdenAcelerador::Enviar { contexto, cola, bufer, desplazamiento, largo } => {
                self.enviar(contexto, cola, bufer, desplazamiento, largo).map(Respuesta::Secuencia)
            }
            OrdenAcelerador::Ejecutar { contexto, cola, unidad, instrucciones, bytes, argumentos, palabras } => {
                let argumentos = self.argumentos(contexto, argumentos, palabras)?;
                let programa = (bytes != 0).then_some((instrucciones, bytes));
                self.ejecutar(contexto, cola, unidad, programa, &argumentos).map(Respuesta::Secuencia)
            }
            OrdenAcelerador::Cancelar { contexto, cola } => self.cancelar(contexto, cola, "cancelado").map(|()| Respuesta::Hecho),
        }
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Vec<Suceso> {
        if numero < self.vectores.cantidad() {
            self.procesar();
            if let Err(f) = self.vectores.confirmar(numero) {
                self.novedad_fallo(format!("{}", f));
            }
        }
        core::mem::take(&mut self.sucesos)
    }

    fn proximo_plazo(&self) -> i64 {
        if !self.sucesos.is_empty() {
            return 0;
        }
        match self.estado {
            Estado::Marcha if self.trabajos() > 0 => self.plazo_vigilia,
            Estado::Marcha => self.plazo_ocio,
            _ => i64::MAX,
        }
    }

    fn vencer(&mut self) -> Vec<Suceso> {
        if matches!(self.estado, Estado::Marcha) {
            let ahora = monotonico();
            if self.trabajos() > 0 {
                if ahora >= self.plazo_vigilia {
                    self.vigilar();
                }
            } else if ahora >= self.plazo_ocio
                && let Err(f) = self.apagar()
            {
                self.diario.avisar(format!("{}", f));
            }
        }
        core::mem::take(&mut self.sucesos)
    }
}

impl Drop for Npu {
    fn drop(&mut self) {
        // Quieta antes de que se suelte su memoria.
        if !self.ausente() {
            if let Err(f) = self.apagar() {
                self.diario.avisar(format!("{}", f));
            }
            if let Err(e) = self.aparato.bus_maestro(false) {
                self.diario.avisar(format!("AparatoBusMaestro: {} ({:?})", e.nombre(), e));
            }
        }
    }
}
