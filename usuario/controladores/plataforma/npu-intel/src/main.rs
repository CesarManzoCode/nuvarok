//! La NPU de Intel (VPU 37xx, 40xx y 50xx): arranque con su firmware, IPC y
//! JSM, contextos con su MMU, colas de trabajos, ahorro, cuelgues y reinicio.
//! El programa compilado lo trae el cliente; aquí se le da memoria, se carga y
//! se ejecuta. Lo planifica el propio firmware.

#![no_std]
#![no_main]

extern crate alloc;

mod contextos;
mod equipo;
mod fw;
mod ipc;
mod memoria;
mod mmu;

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::{monotonico, pared};
use controlador::familias::plataforma::{
    Clase, ControladorPlataforma, IdParte, InfoAcelerador, Lectura, Novedad, Orden, OrdenAcelerador, Parte, Plataforma,
    Respuesta, Suceso, SucesoAcelerador, ZonaAcelerador,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::pci::capacidades::Capacidades;
use controlador::pci::dma::Dma;
use controlador::pci::irq::Vectores;
use controlador::pci::mmio::Registros;
use controlador::{Causa, Con, Contexto, Fallo, Regla, espera};
use nv::Aparato;

use crate::contextos::{Bufer, COLAS_POR_CONTEXTO, Cola, Espacio, PRIMER_CONTEXTO, Trabajo, ULTIMO_CONTEXTO};
use crate::equipo::{Equipo, Gen};
use crate::fw::{Imagen, Parametros};
use crate::ipc::{Carga, Ipc};
use crate::memoria::{Rango, Rangos, Tablas};
use crate::mmu::Mmu;

controlador::modulo! {
    nombre: "ctl-plataforma-npu-intel",
    familia: Plataforma,
    reglas: &[
        Regla::pci(0x8086, 0x7d1d).dato(0),
        Regla::pci(0x8086, 0xad1d).dato(0),
        Regla::pci(0x8086, 0x643e).dato(1),
        Regla::pci(0x8086, 0xb03e).dato(2),
        Regla::pci(0x8086, 0xfd3e).dato(2),
    ],
    firmware: &[
        "intel/vpu/vpu_37xx_v1.bin",
        "intel/vpu/vpu_37xx_v0.0.bin",
        "intel/vpu/vpu_40xx_v1.bin",
        "intel/vpu/vpu_40xx_v0.0.bin",
        "intel/vpu/vpu_50xx_v1.bin",
        "intel/vpu/vpu_50xx_v0.0.bin",
    ],
    iniciar: iniciar,
}

const PARTE: IdParte = 0;
const AVISO_IRQ: u32 = 0;
const SEGUNDO: i64 = 1_000_000_000;
/// Sin trabajos durante esto, la NPU se duerme (D0i3).
const OCIO_NS: i64 = SEGUNDO;
/// Cada cuánto se mira el latido con trabajos en curso.
const LATIDO_NS: i64 = 2 * SEGUNDO;
/// Latidos seguidos que se le conceden a un trabajo: un minuto.
const LATIDOS_MAXIMOS: u32 = 30;
/// Recuperaciones seguidas, en un minuto, antes de darla por rota.
const RECUPERACIONES: u32 = 3;
const PLAZO_MENSAJE: u64 = 500_000;
const PLAZO_ARRANQUE: u64 = 1_000_000;

enum Estado {
    Lista,
    /// En D0i3 por ocio. Con `entrada` se vuelve en tibio.
    Dormida { entrada: u64, desde: i64, contador: u64 },
    /// El sistema está suspendido.
    Apagada,
    Rota(String),
}

/// Lo que el firmware y el host comparten en el contexto global.
struct Compartido {
    espacio: Espacio,
    /// El contexto reservado que la MMU tiene que tener.
    _reservado: Tablas,
    parametros: Bufer,
    _version: Bufer,
    region: Bufer,
    critico: Bufer,
    detallado: Bufer,
    shave: Option<Bufer>,
}

struct Npu {
    aparato: Aparato,
    vectores: Vectores,
    equipo: Equipo,
    dma: Dma,
    bits: u32,
    rangos: Rangos,
    mmu: Mmu,
    imagen: Imagen,
    archivo: &'static str,
    ipc: Ipc,
    global: Compartido,
    contextos: BTreeMap<u32, contextos::Contexto>,
    timbres: BTreeSet<u32>,
    desalojo: (u64, u64),
    estado: Estado,
    diario: Diario,
    sucesos: Vec<Suceso>,
    plazo_latido: i64,
    ultimo_latido: u64,
    latidos: u32,
    plazo_ocio: i64,
    recuperaciones: u32,
    primera_recuperacion: i64,
    hechos: u64,
    fallidos: u64,
}

fn nombre_estado(n: u32) -> &'static str {
    match n {
        1 => "el firmware no entendió el programa",
        2 => "error al procesar",
        3 => "interrumpido",
        4 => "abortado",
        5 => "violó la memoria de su contexto",
        6 => "violó la memoria global",
        7 => "formato de entrada equivocado",
        8 => "usa una operación de red que no hay",
        9 => "referencia inválida",
        0xa => "sin recursos",
        0xb => "no implementado",
        0xc => "error interno del firmware",
        0xd => "interrumpido a medias",
        0xe => "violó su contexto en el hardware",
        0xf => "no se dejó interrumpir a tiempo",
        _ => "error desconocido",
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, avisos, firmware, mut diario, dato, .. } = contexto;
    let aparato = aparato.pci()?;
    let generacion = match dato {
        0 => Gen::V37,
        1 => Gen::V40,
        _ => Gen::V50,
    };
    Capacidades::de(&aparato).despertar()?;
    let dispositivo = aparato.config_leer(0x02, 2).con("leer el identificador PCI")? as u16;
    let revision = aparato.config_leer(0x08, 1).con("leer la revisión PCI")? as u8;
    aparato.bus_maestro(true).con("AparatoBusMaestro")?;
    let ip = Registros::bar(&aparato, 0, equipo::minimo_ip(generacion))?;
    let boton = Registros::bar(&aparato, 4, equipo::MINIMO_BUTTRESS)?;
    let equipo = Equipo::nuevo(generacion, ip, boton, dispositivo, revision)?;
    diario.anotar(format!("NPU {} ({:04x}, revisión {}), {}..{} MHz", generacion.nombre(), dispositivo, revision, equipo.mhz(equipo.min), equipo.mhz(equipo.max)));

    // La 37xx alcanza 38 bits de bus y las demás 42. A `Dma` se le piden 40 para
    // no obligar a la memoria a ser contigua y baja; las tablas comprueban lo real.
    let bits = if generacion == Gen::V37 { 38 } else { 42 };
    let dma = Dma::nuevo(&aparato, 40.max(bits))?;
    let vectores = Vectores::pedir(&aparato, &avisos, AVISO_IRQ, 1, 1)?;
    diario.anotar(format!("interrupciones por {}", vectores.nombre()));

    let rangos = memoria::rangos(generacion);
    let (archivo, bytes) = firmware.primero(&fw::nombres(generacion))?;
    let imagen = Imagen::leer(bytes, &rangos).map_err(|f| f.en(archivo))?;
    diario.anotar(format!("firmware {}: {}", archivo, imagen.version));

    // En las generaciones nuevas la zona baja pisa la del firmware y la global:
    // en el contexto global empieza después de ellas.
    let baja = if rangos.baja.contiene(rangos.firmware.desde, rangos.firmware.bytes) {
        let desde = rangos.global.fin();
        Rango { desde, bytes: rangos.baja.fin().saturating_sub(desde) }
    } else {
        rangos.baja
    };
    let mut global = Espacio::nuevo(&dma, bits, rangos.global, baja, rangos.firmware)?;
    let parametros = global.reservar_en(&dma, imagen.parametros, fw::PARAMETROS)?;
    let version = global.reservar_en(&dma, imagen.texto_version, fw::PARAMETROS)?;
    let region = global.reservar_en(&dma, imagen.region, imagen.region_bytes)?;
    if let Some((desde, bytes)) = imagen.solo_lectura {
        global.tablas.solo_lectura(desde, bytes);
    }
    let salida = global.reservar(&dma, ipc::AREA as u64, ZonaAcelerador::General)?;
    let entrada = global.reservar(&dma, ipc::AREA as u64, ZonaAcelerador::General)?;
    let critico = global.reservar(&dma, 512 * 1024, ZonaAcelerador::General)?;
    let detallado = global.reservar(&dma, 1024 * 1024, ZonaAcelerador::General)?;
    let shave = match imagen.shave_bytes {
        0 => None,
        n => Some(global.reservar(&dma, n, ZonaAcelerador::Baja)?),
    };
    let ipc = Ipc::nuevo(salida.mem, salida.direccion, entrada.mem, entrada.direccion);

    let mut mmu = Mmu::nueva(&dma)?;
    let reservado = Tablas::nuevas(&dma, bits)?;
    mmu.poner_contexto(&equipo.ip, 0, global.tablas.raiz())?;
    mmu.poner_contexto(&equipo.ip, 1, reservado.raiz())?;

    let desalojo = imagen.desalojo;
    let mut npu = Npu {
        aparato,
        vectores,
        equipo,
        dma,
        bits,
        rangos,
        mmu,
        imagen,
        archivo,
        ipc,
        global: Compartido {
            espacio: global,
            _reservado: reservado,
            parametros,
            _version: version,
            region,
            critico,
            detallado,
            shave,
        },
        contextos: BTreeMap::new(),
        timbres: BTreeSet::new(),
        desalojo,
        estado: Estado::Apagada,
        diario,
        sucesos: Vec::new(),
        plazo_latido: i64::MAX,
        ultimo_latido: 0,
        latidos: 0,
        plazo_ocio: i64::MAX,
        recuperaciones: 0,
        primera_recuperacion: 0,
        hechos: 0,
        fallidos: 0,
    };
    npu.arrancar(None)?;
    Ok(Box::new(npu))
}

impl Npu {
    fn ahora_us() -> u64 {
        u64::try_from(pared()).unwrap_or(0) / 1000
    }

    fn trabajos(&self) -> usize {
        self.contextos.values().map(|c| c.trabajos.len()).sum()
    }

    fn fallo_novedad(&mut self, texto: String) {
        self.diario.avisar(texto.clone());
        self.sucesos.push(Suceso { parte: PARTE, que: Novedad::Fallo(texto) });
    }

    // --- Arrancar y parar -----------------------------------------------------------------------

    /// Enciende, carga (o retoma) el firmware y lo espera. `tibio`: (entrada,
    /// cuándo se durmió, contador de la NPU entonces).
    fn arrancar(&mut self, tibio: Option<(u64, i64, u64)>) -> Result<(), Fallo> {
        let hecho = self.arrancar_pasos(tibio);
        if let Err(f) = &hecho {
            self.diario.avisar(format!("la NPU no arrancó: {}; {}", f, self.equipo.estado()));
            for linea in fw::registro(&self.global.critico.mem) {
                self.diario.avisar(format!("firmware: {}", linea));
            }
            self.parar();
        }
        hecho
    }

    fn arrancar_pasos(&mut self, tibio: Option<(u64, i64, u64)>) -> Result<(), Fallo> {
        let mut notas = Vec::new();
        let encendido = self.equipo.encender(&mut notas);
        for n in notas {
            self.diario.anotar(n);
        }
        encendido.map_err(|f| f.en("encender la NPU"))?;
        self.mmu.encender(&self.equipo.ip).map_err(|f| f.en("encender su MMU"))?;
        let entrada = match tibio {
            Some((entrada, desde, contador)) => {
                let dormida = u64::try_from(monotonico().saturating_sub(desde)).unwrap_or(0) / 1000;
                fw::parametros_en_tibio(&self.global.parametros.mem, dormida, contador, Self::ahora_us());
                entrada
            }
            None => {
                self.preparar_frio();
                self.imagen.entrada
            }
        };
        self.equipo.arrancar(entrada).map_err(|f| f.en("arrancar el procesador de la NPU"))?;
        self.ipc.esperar_arranque(&self.equipo, PLAZO_ARRANQUE)?;
        self.equipo.irq_encender();
        if tibio.is_none() {
            self.tras_arranque()?;
            self.diario.anotar(format!("NPU en marcha, {} MHz", self.equipo.megahercios()));
        }
        self.estado = Estado::Lista;
        self.ultimo_latido = 0;
        self.plazo_ocio = monotonico().saturating_add(OCIO_NS);
        Ok(())
    }

    /// Nada de lo que el firmware supiera vale: IPC, colas, parámetros y código.
    fn preparar_frio(&mut self) {
        self.ipc.limpiar();
        for c in self.contextos.values_mut() {
            for cola in c.colas.values_mut() {
                cola.registrada = false;
                cola.vaciar();
            }
        }
        let e = &self.equipo;
        let x = Parametros {
            bus: 0,
            reloj_de_medida: e.reloj_de_medida(),
            rangos: self.rangos,
            generacion: e.generacion,
            ipc: (self.ipc.entrada_npu, ipc::AREA as u64),
            shave: self.global.shave.as_ref().map_or(0, |b| b.direccion),
            revision: u32::from(e.revision),
            dispositivo: u32::from(e.dispositivo),
            tejas: e.tejas,
            sku: e.sku,
            relaciones: (e.min, e.pn, e.max),
            registro_critico: (self.global.critico.direccion, self.global.critico.bytes()),
            registro_detallado: (self.global.detallado.direccion, self.global.detallado.bytes()),
            telemetria: e.telemetria(),
            ahora_us: Self::ahora_us(),
        };
        fw::parametros_en_frio(&self.global.parametros.mem, &x);
        self.imagen.cargar(&self.global.region.mem);
    }

    fn tras_arranque(&mut self) -> Result<(), Fallo> {
        let pedido = u64::from(fw::desalojo_al_arrancar(&self.global.parametros.mem));
        if pedido != 0 {
            if !(2 << 20..=32 << 20).contains(&pedido) {
                return Err(Fallo::protocolo(format!("el firmware pide {} bytes para desalojar", pedido)));
            }
            self.desalojo = (pedido.next_multiple_of(4096), 0);
        }
        // Gracia, cuota y gracia de proceso por banda: ocio, normal, foco y
        // tiempo real; la banda normal se queda el 10 %.
        let mut c = Carga::nueva().u32(48, 10);
        for (i, (gracia, cuota)) in [(0, 160_000), (50_000, 300_000), (50_000, 200_000), (0, 200_000)].into_iter().enumerate() {
            c = c.u32(i * 4, gracia).u32(16 + i * 4, cuota).u32(32 + i * 4, 50_000);
        }
        self.pedir(ipc::CANAL_ASINCRONO, ipc::PONER_BANDAS, c).map(|_| ()).map_err(|f| f.en("bandas de prioridad"))
    }

    fn pedir(&mut self, canal: u16, tipo: u32, carga: Carga) -> Result<Carga, Fallo> {
        self.ipc.pedir(&self.equipo, canal, tipo, carga, PLAZO_MENSAJE)
    }

    /// Sin interrupciones, la IP reiniciada y en D0i3.
    fn parar(&mut self) {
        self.equipo.irq_apagar();
        self.mmu.apagada();
        if let Err(f) = self.equipo.apagar() {
            self.diario.avisar(format!("al apagar la NPU: {}", f));
        }
        self.estado = Estado::Apagada;
        self.plazo_latido = i64::MAX;
        self.plazo_ocio = i64::MAX;
    }

    /// El firmware guarda su estado y la NPU queda en D0i3.
    fn dormir(&mut self) -> Result<(), Fallo> {
        if !matches!(self.estado, Estado::Lista) {
            return Ok(());
        }
        let pedido = self.pedir(ipc::CANAL_GENERAL, ipc::ENTRAR_D0I3, Carga::nueva().u32(0, 1));
        let quieta = pedido.is_ok() && espera::hasta(5_000, || self.equipo.ocioso());
        let entrada = if quieta { fw::entrada_en_tibio(&self.global.parametros.mem) } else { 0 };
        let contador = self.equipo.contador();
        self.parar();
        self.estado = Estado::Dormida { entrada, desde: monotonico(), contador };
        match pedido {
            Err(f) => Err(f.en("dormir la NPU")),
            Ok(_) if !quieta => Err(Fallo::plazo("que la NPU quede quieta antes de dormir")),
            Ok(_) => Ok(()),
        }
    }

    /// La deja lista para recibir órdenes.
    fn despabilar(&mut self) -> Result<(), Fallo> {
        match &self.estado {
            Estado::Lista => Ok(()),
            Estado::Rota(t) => Err(Fallo::nuevo(Causa::Ausente, format!("la NPU quedó fuera de servicio: {}", t))),
            Estado::Apagada => Err(Fallo::nuevo(Causa::Suspendido, "la NPU está suspendida")),
            &Estado::Dormida { entrada, desde, contador } => {
                if entrada != 0 {
                    match self.arrancar(Some((entrada, desde, contador))) {
                        Ok(()) => return Ok(()),
                        Err(f) => self.diario.avisar(format!("no volvió en tibio, se arranca de cero: {}", f)),
                    }
                }
                self.arrancar(None).map_err(|f| {
                    self.estado = Estado::Rota(f.texto.clone());
                    f
                })
            }
        }
    }

    /// Algo grave: se pierde lo en curso y se arranca de cero.
    fn recuperar(&mut self, motivo: &str) {
        let detalle = format!("se reinicia la NPU: {}; {}", motivo, self.equipo.estado());
        self.fallo_novedad(detalle);
        for linea in fw::registro(&self.global.critico.mem) {
            self.diario.avisar(format!("firmware: {}", linea));
        }
        let todos: Vec<u32> = self.contextos.keys().copied().collect();
        for c in todos {
            self.fallar(c, None, motivo);
        }
        self.parar();
        let ahora = monotonico();
        if ahora.saturating_sub(self.primera_recuperacion) > 60 * SEGUNDO {
            self.primera_recuperacion = ahora;
            self.recuperaciones = 0;
        }
        self.recuperaciones += 1;
        let resultado = if self.recuperaciones > RECUPERACIONES {
            Err(Fallo::protocolo(format!("se reinició {} veces en un minuto", RECUPERACIONES)))
        } else {
            self.arrancar(None)
        };
        if let Err(f) = resultado {
            self.estado = Estado::Rota(f.texto.clone());
            self.fallo_novedad(format!("la NPU quedó fuera de servicio: {}", f));
        }
    }

    // --- Trabajos -------------------------------------------------------------------------------

    /// Da por fallidos los trabajos en curso de un contexto (o de una cola).
    fn fallar(&mut self, contexto: u32, cola: Option<u32>, motivo: &str) {
        let Some(c) = self.contextos.get_mut(&contexto) else { return };
        let cuales: Vec<u32> = c.trabajos.iter().filter(|(_, t)| cola.is_none_or(|q| t.cola == q)).map(|(n, _)| *n).collect();
        for n in cuales {
            if let Some(t) = c.trabajos.remove(&n) {
                self.fallidos += 1;
                self.sucesos.push(Suceso {
                    parte: PARTE,
                    que: Novedad::Acelerador(SucesoAcelerador {
                        contexto,
                        cola: t.cola,
                        secuencia: t.secuencia,
                        error: Some(String::from(motivo)),
                    }),
                });
            }
        }
    }

    /// Convierte en sucesos lo que el firmware dio por terminado y aborta a los
    /// contextos que dejaron al motor pidiendo reinicio.
    fn recoger(&mut self) {
        let mut culpables = Vec::new();
        while let Some(t) = self.ipc.terminados.pop_front() {
            let contexto = t.trabajo >> 8;
            let Some(c) = self.contextos.get_mut(&contexto) else { continue };
            let Some(hecho) = c.trabajos.remove(&t.trabajo) else { continue };
            c.sincronizar();
            let error = (t.estado != 0).then(|| format!("{} (estado {:#x})", nombre_estado(t.estado), t.estado));
            match &error {
                None => self.hechos += 1,
                Some(e) => {
                    self.fallidos += 1;
                    self.diario.anotar(format!("trabajo {} del contexto {}: {}", hecho.secuencia, contexto, e));
                }
            }
            if (0xe..=0x1f).contains(&t.estado) {
                culpables.push(contexto);
            }
            self.sucesos.push(Suceso {
                parte: PARTE,
                que: Novedad::Acelerador(SucesoAcelerador { contexto, cola: hecho.cola, secuencia: hecho.secuencia, error }),
            });
            self.latidos = 0;
        }
        while let Some(q) = self.ipc.quejas.pop_front() {
            self.diario.anotar(q);
        }
        if self.trabajos() == 0 {
            self.plazo_latido = i64::MAX;
            if matches!(self.estado, Estado::Lista) {
                self.plazo_ocio = monotonico().saturating_add(OCIO_NS);
            }
        }
        if !culpables.is_empty() {
            self.abortar(&culpables, false, "el trabajo dejó al motor pidiendo reinicio");
        }
    }

    /// Reinicia el motor y saca a los culpables. Con `averiguar`, los dice el
    /// firmware en su respuesta; si no puede, se reinicia todo.
    fn abortar(&mut self, conocidos: &[u32], averiguar: bool, motivo: &str) {
        let respuesta = match self.pedir(ipc::CANAL_ASINCRONO, ipc::RESET_MOTOR, Carga::nueva()) {
            Ok(r) => r,
            Err(f) => return self.recuperar(&format!("{}; y el motor no se dejó reiniciar: {}", motivo, f)),
        };
        let culpables: Vec<u32> = if averiguar {
            let n = respuesta.leer32(4) as usize;
            if !(1..=2).contains(&n) {
                return self.recuperar(&format!("{}; el firmware no sabe quién fue ({} contextos)", motivo, n));
            }
            (0..n).map(|i| respuesta.leer32(8 + i * 24)).collect()
        } else {
            conocidos.to_vec()
        };
        for c in culpables {
            self.abortar_contexto(c, motivo);
        }
        if let Err(f) = self.mmu.descartar_eventos(&self.equipo.ip) {
            return self.recuperar(&format!("no se pudo vaciar la cola de eventos de la MMU: {}", f));
        }
        if let Err(f) = self.pedir(ipc::CANAL_ASINCRONO, ipc::REANUDAR_MOTOR, Carga::nueva()) {
            self.recuperar(&format!("el motor no se reanudó: {}", f));
        }
    }

    fn abortar_contexto(&mut self, contexto: u32, motivo: &str) {
        let Some(c) = self.contextos.get_mut(&contexto) else { return };
        if c.averiado {
            return;
        }
        c.averiado = true;
        let colas: Vec<u32> = c.colas.keys().copied().collect();
        for q in colas {
            self.desregistrar(contexto, q);
        }
        if let Err(f) = self.mmu.callar(&self.equipo.ip, contexto) {
            self.diario.avisar(format!("contexto {}: {}", contexto, f));
        }
        self.fallar(contexto, None, motivo);
        self.fallo_novedad(format!("contexto {} abortado: {}", contexto, motivo));
    }

    /// El firmware con trabajos en curso: ¿sigue avanzando?
    fn vigilar(&mut self) {
        let ahora = monotonico();
        self.plazo_latido = ahora.saturating_add(LATIDO_NS);
        // Por si se perdió una interrupción.
        if let Err(f) = self.ipc.vaciar(&self.equipo) {
            return self.recuperar(&format!("{}", f));
        }
        self.recoger();
        if self.trabajos() == 0 || !matches!(self.estado, Estado::Lista) {
            return;
        }
        match self.pedir(ipc::CANAL_ASINCRONO, ipc::LATIDO, Carga::nueva()) {
            Ok(r) if r.leer64(8) > self.ultimo_latido && self.latidos < LATIDOS_MAXIMOS => {
                self.ultimo_latido = r.leer64(8);
                self.latidos += 1;
            }
            Ok(_) => {
                self.latidos = 0;
                self.abortar(&[], true, "un trabajo no termina (venció su plazo)");
            }
            Err(f) => self.recuperar(&format!("el firmware no contesta el latido: {}", f)),
        }
        self.recoger();
    }

    fn interrupcion(&mut self) {
        if !matches!(self.estado, Estado::Lista) {
            return;
        }
        let causas = self.equipo.irq_leer();
        let leido = self.ipc.vaciar(&self.equipo);
        let eventos = if causas.mmu_eventos { self.mmu.leer_eventos(&self.equipo.ip) } else { Vec::new() };
        let error_mmu = if causas.mmu_error { self.mmu.errores(&self.equipo.ip) } else { None };
        self.equipo.irq_rearmar();
        for n in causas.notas {
            self.diario.avisar(n);
        }
        let mut graves = causas.graves;
        if let Err(f) = leido {
            graves.push(format!("{}", f));
        }
        graves.extend(error_mmu);
        let mut culpables = Vec::new();
        for e in eventos {
            let texto = e.describir();
            self.diario.avisar(texto.clone());
            if e.ssid < PRIMER_CONTEXTO {
                graves.push(texto);
            } else if !culpables.contains(&e.ssid) {
                culpables.push(e.ssid);
            }
        }
        if !graves.is_empty() {
            self.recoger();
            return self.recuperar(&graves.join("; "));
        }
        self.recoger();
        if !culpables.is_empty() {
            self.abortar(&culpables, false, "accedió a memoria que no es suya");
            self.recoger();
        }
    }

    // --- Colas ----------------------------------------------------------------------------------

    fn registrar(&mut self, contexto: u32, cola: u32) -> Result<(), Fallo> {
        let q = self.contextos.get_mut(&contexto).and_then(|c| c.colas.get_mut(&cola)).ok_or_else(sin_cola)?;
        q.vaciar();
        let (base, timbre, banda) = (q.anillo.direccion, q.timbre, q.banda);
        let crear = Carga::nueva()
            .u64(0, u64::from(contexto))
            .u32(8, contexto)
            .u64(16, u64::from(contexto))
            .u64(24, u64::from(cola))
            .u64(32, base)
            .u32(40, 4096);
        self.pedir(ipc::CANAL_ASINCRONO, ipc::CREAR_COLA, crear).map_err(|f| f.en("crear la cola en el firmware"))?;
        // Cuota de contexto y gracia frente a iguales, en µs del firmware.
        let propiedades = Carga::nueva().u32(0, contexto).u64(8, u64::from(cola)).u32(16, banda).u64(32, 20_000).u64(40, 10_000);
        let timbrar = Carga::nueva().u32(0, timbre).u32(4, contexto).u64(8, u64::from(cola)).u64(16, base).u64(24, 4096);
        let hecho = self
            .pedir(ipc::CANAL_ASINCRONO, ipc::PROPIEDADES, propiedades)
            .and_then(|_| self.pedir(ipc::CANAL_ASINCRONO, ipc::REGISTRAR_TIMBRE, timbrar));
        if let Err(f) = hecho {
            let destruir = Carga::nueva().u32(0, contexto).u64(8, u64::from(cola));
            if let Err(g) = self.pedir(ipc::CANAL_ASINCRONO, ipc::DESTRUIR_COLA, destruir) {
                self.diario.avisar(format!("no se pudo deshacer la cola: {}", g));
            }
            return Err(f.en("registrar la cola"));
        }
        if let Some(q) = self.contextos.get_mut(&contexto).and_then(|c| c.colas.get_mut(&cola)) {
            q.registrada = true;
        }
        Ok(())
    }

    /// La quita del firmware, que abandona lo que tuviera en ella.
    fn desregistrar(&mut self, contexto: u32, cola: u32) {
        let Some(q) = self.contextos.get_mut(&contexto).and_then(|c| c.colas.get_mut(&cola)) else { return };
        if !q.registrada || !matches!(self.estado, Estado::Lista) {
            q.registrada = false;
            return;
        }
        q.registrada = false;
        let timbre = q.timbre;
        let quitar = Carga::nueva().u32(0, timbre);
        let destruir = Carga::nueva().u32(0, contexto).u64(8, u64::from(cola));
        for (tipo, carga) in [(ipc::DESREGISTRAR_TIMBRE, quitar), (ipc::DESTRUIR_COLA, destruir)] {
            if let Err(f) = self.pedir(ipc::CANAL_ASINCRONO, tipo, carga) {
                self.diario.avisar(format!("contexto {}, cola {}: {}", contexto, cola, f));
            }
        }
    }

    /// Para lo que la cola tenga en curso, parando antes el motor.
    fn cancelar(&mut self, contexto: u32, cola: u32, motivo: &str) -> Result<(), Fallo> {
        let c = self.contextos.get(&contexto).ok_or_else(sin_contexto)?;
        if !c.colas.contains_key(&cola) {
            return Err(sin_cola());
        }
        if !c.trabajos.values().any(|t| t.cola == cola) {
            return Ok(());
        }
        self.despabilar()?;
        let parado = self.pedir(ipc::CANAL_ASINCRONO, ipc::RESET_MOTOR, Carga::nueva());
        if let Err(f) = parado {
            self.recuperar(&format!("el motor no se dejó parar al cancelar: {}", f));
            return Ok(());
        }
        self.desregistrar(contexto, cola);
        self.fallar(contexto, Some(cola), motivo);
        if let Err(f) = self.pedir(ipc::CANAL_ASINCRONO, ipc::REANUDAR_MOTOR, Carga::nueva()) {
            self.recuperar(&format!("el motor no se reanudó: {}", f));
        }
        self.recoger();
        Ok(())
    }

    fn crear_cola(&mut self, contexto: u32, prioridad: u8) -> Result<u32, Fallo> {
        self.despabilar()?;
        let timbre = (1..=255).find(|n| !self.timbres.contains(n)).ok_or_else(|| Fallo::nuevo(Causa::Lleno, "no quedan timbres"))?;
        let c = self.contextos.get_mut(&contexto).ok_or_else(sin_contexto)?;
        if c.averiado {
            return Err(averiado());
        }
        let id = c.numero_de_cola()?;
        // Las prioridades 1 a 4 son ocio, normal, foco y tiempo real; 0, la normal.
        let banda = match prioridad {
            1 => 0,
            3 => 2,
            4.. => 3,
            _ => 1,
        };
        let primario = match self.desalojo.0 {
            0 => None,
            n => Some(c.espacio.reservar(&self.dma, n, ZonaAcelerador::General)?),
        };
        let secundario = match self.desalojo.1 {
            0 => None,
            n => match c.espacio.reservar(&self.dma, n, ZonaAcelerador::Alta) {
                Ok(b) => Some(b),
                Err(f) => {
                    if let Some(p) = &primario {
                        c.espacio.desmapear(p);
                    }
                    return Err(f);
                }
            },
        };
        let anillo = match self.global.espacio.reservar(&self.dma, 4096, ZonaAcelerador::General) {
            Ok(b) => b,
            Err(f) => {
                for p in [&primario, &secundario].into_iter().flatten() {
                    c.espacio.desmapear(p);
                }
                return Err(f);
            }
        };
        c.colas.insert(id, Cola { anillo, timbre, banda, registrada: false, desalojo: (primario, secundario), siguiente_secuencia: 1 });
        self.timbres.insert(timbre);
        let hecho = self
            .mmu
            .invalidar(&self.equipo.ip, contexto)
            .and_then(|()| self.mmu.invalidar(&self.equipo.ip, 0))
            .and_then(|()| self.registrar(contexto, id));
        match hecho {
            Ok(()) => Ok(id),
            Err(f) => {
                self.quitar_cola(contexto, id);
                Err(f)
            }
        }
    }

    fn quitar_cola(&mut self, contexto: u32, cola: u32) {
        self.desregistrar(contexto, cola);
        let Some(c) = self.contextos.get_mut(&contexto) else { return };
        let Some(mut q) = c.colas.remove(&cola) else { return };
        self.timbres.remove(&q.timbre);
        self.global.espacio.desmapear(&q.anillo);
        for b in [q.desalojo.0.as_ref(), q.desalojo.1.as_ref()].into_iter().flatten() {
            c.espacio.desmapear(b);
        }
        // La memoria se suelta cuando la MMU ya olvidó las traducciones.
        for ssid in [0, contexto] {
            if let Err(f) = self.mmu.invalidar(&self.equipo.ip, ssid) {
                self.diario.avisar(format!("contexto {}: {}", ssid, f));
            }
        }
        q.desalojo = (None, None);
    }

    fn enviar(&mut self, contexto: u32, cola: u32, bufer: u32, desplazamiento: u64, largo: u64) -> Result<u64, Fallo> {
        let c = self.contextos.get(&contexto).ok_or_else(sin_contexto)?;
        if c.averiado {
            return Err(averiado());
        }
        let b = c.buferes.get(&bufer).ok_or_else(sin_bufer)?;
        if desplazamiento >= b.bytes() || largo > b.bytes() - desplazamiento {
            return Err(Fallo::nuevo(Causa::Argumento, format!("{:#x}+{:#x} se sale del búfer", desplazamiento, largo)));
        }
        let programa = b.direccion + desplazamiento;
        if !c.colas.contains_key(&cola) {
            return Err(sin_cola());
        }
        self.despabilar()?;
        if self.contextos.get(&contexto).and_then(|c| c.colas.get(&cola)).is_some_and(|q| !q.registrada) {
            self.registrar(contexto, cola)?;
        }
        let era_ociosa = self.trabajos() == 0;
        let c = self.contextos.get_mut(&contexto).ok_or_else(sin_contexto)?;
        c.sincronizar();
        let trabajo = c.numero_de_trabajo(contexto)?;
        let q = c.colas.get_mut(&cola).ok_or_else(sin_cola)?;
        q.poner(programa, trabajo)?;
        let secuencia = q.siguiente_secuencia;
        q.siguiente_secuencia += 1;
        let timbre = q.timbre;
        c.trabajos.insert(trabajo, Trabajo { cola, secuencia });
        self.equipo.timbre(timbre);
        self.plazo_ocio = i64::MAX;
        if era_ociosa {
            self.latidos = 0;
            self.ultimo_latido = 0;
            self.plazo_latido = monotonico().saturating_add(LATIDO_NS);
        }
        Ok(secuencia)
    }

    // --- Contextos ------------------------------------------------------------------------------

    fn crear_contexto(&mut self) -> Result<u32, Fallo> {
        if let Estado::Rota(t) = &self.estado {
            return Err(Fallo::nuevo(Causa::Ausente, format!("la NPU quedó fuera de servicio: {}", t)));
        }
        let ssid = (PRIMER_CONTEXTO..=ULTIMO_CONTEXTO)
            .find(|n| !self.contextos.contains_key(n))
            .ok_or_else(|| Fallo::nuevo(Causa::Lleno, "no quedan contextos"))?;
        let espacio = Espacio::cliente(&self.dma, self.bits, &self.rangos)?;
        self.mmu.poner_contexto(&self.equipo.ip, ssid, espacio.tablas.raiz())?;
        self.mmu.invalidar(&self.equipo.ip, ssid)?;
        self.contextos.insert(ssid, contextos::Contexto::nuevo(espacio));
        Ok(ssid)
    }

    fn destruir_contexto(&mut self, contexto: u32) -> Result<(), Fallo> {
        let c = self.contextos.get(&contexto).ok_or_else(sin_contexto)?;
        let colas: Vec<u32> = c.colas.keys().copied().collect();
        let en_curso = !c.trabajos.is_empty();
        if en_curso || c.colas.values().any(|q| q.registrada) {
            self.despabilar()?;
        }
        for q in &colas {
            if en_curso {
                self.cancelar(contexto, *q, "el contexto se destruyó")?;
            }
            self.quitar_cola(contexto, *q);
        }
        self.mmu.quitar_contexto(&self.equipo.ip, contexto)?;
        self.contextos.remove(&contexto);
        Ok(())
    }

    fn reservar(&mut self, contexto: u32, bytes: u64, zona: ZonaAcelerador) -> Result<Respuesta, Fallo> {
        let c = self.contextos.get_mut(&contexto).ok_or_else(sin_contexto)?;
        let b = c.espacio.reservar(&self.dma, bytes, zona)?;
        let manija = b.mem.memoria().manija().duplicar_igual().con("ManijaDuplicar de la memoria");
        let (direccion, manija) = match manija.and_then(|m| self.mmu.invalidar(&self.equipo.ip, contexto).map(|()| m)) {
            Ok(m) => (b.direccion, m),
            Err(f) => {
                c.espacio.desmapear(&b);
                return Err(f);
            }
        };
        let bufer = c.guardar_bufer(b)?;
        Ok(Respuesta::Memoria { bufer, direccion, memoria: nv::Memoria::desde_manija(manija) })
    }

    fn liberar(&mut self, contexto: u32, bufer: u32) -> Result<(), Fallo> {
        let c = self.contextos.get_mut(&contexto).ok_or_else(sin_contexto)?;
        if !c.trabajos.is_empty() {
            return Err(Fallo::nuevo(Causa::Rechazado, "el contexto tiene trabajos en curso que pueden usar ese búfer"));
        }
        let b = c.buferes.remove(&bufer).ok_or_else(sin_bufer)?;
        c.espacio.desmapear(&b);
        self.mmu.invalidar(&self.equipo.ip, contexto)
    }

    fn info(&self) -> InfoAcelerador {
        let usados: u64 = self.contextos.values().flat_map(|c| c.buferes.values()).map(Bufer::bytes).sum();
        let total = self.rangos.general.bytes;
        InfoAcelerador {
            nombre: format!("NPU de Intel {}", self.equipo.generacion.nombre()),
            arquitectura: format!("intel-npu-{}", self.equipo.generacion.nombre()),
            firmware: self.imagen.version.clone(),
            memoria_total: total,
            memoria_libre: total.saturating_sub(usados),
            contextos_maximos: ULTIMO_CONTEXTO - PRIMER_CONTEXTO + 1,
            colas_por_contexto: COLAS_POR_CONTEXTO as u32,
        }
    }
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

fn averiado() -> Fallo {
    Fallo::nuevo(Causa::Rechazado, "el contexto falló y quedó abortado: hay que destruirlo y crear otro")
}

impl Comun for Npu {
    fn describir(&self) -> String {
        let estado = match &self.estado {
            Estado::Lista => format!("en marcha, {} MHz", self.equipo.megahercios()),
            Estado::Dormida { .. } => String::from("dormida (D0i3)"),
            Estado::Apagada => String::from("suspendida"),
            Estado::Rota(t) => format!("fuera de servicio: {}", t),
        };
        format!(
            "NPU de Intel {} ({:04x}, revisión {}), versión de IP {:#010x}\nfirmware {} ({})\n{}; {}..{} MHz\n{} contextos, {} trabajos en curso, {} hechos, {} fallidos",
            self.equipo.generacion.nombre(),
            self.equipo.dispositivo,
            self.equipo.revision,
            self.equipo.version(),
            self.imagen.version,
            self.archivo,
            estado,
            self.equipo.mhz(self.equipo.min),
            self.equipo.mhz(self.equipo.max),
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
        if matches!(self.estado, Estado::Lista) && self.trabajos() > 0 {
            // Un par de segundos para que termine lo que está corriendo.
            espera::hasta(2_000_000, || {
                let leido = self.ipc.vaciar(&self.equipo);
                self.recoger();
                leido.is_err() || self.trabajos() == 0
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
        if matches!(self.estado, Estado::Lista) {
            if let Err(f) = self.dormir() {
                notas.push(format!("NPU: {}", f));
            }
        }
        self.estado = Estado::Apagada;
        if let Err(e) = self.aparato.bus_maestro(false) {
            notas.push(format!("NPU: AparatoBusMaestro: {} ({:?})", e.nombre(), e));
        }
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        Capacidades::de(&self.aparato).despertar()?;
        self.aparato.bus_maestro(true).con("AparatoBusMaestro")?;
        // Tras suspender el sistema no se confía en lo que guardara la NPU.
        self.arrancar(None)?;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: vec![String::from("NPU arrancada de cero")] })
    }
}

impl ControladorPlataforma for Npu {
    fn partes(&self) -> Vec<Parte> {
        vec![Parte {
            id: PARTE,
            clase: Clase::Acelerador,
            nombre: format!("NPU de Intel {}", self.equipo.generacion.nombre()),
            ruta: String::new(),
        }]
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
            OrdenAcelerador::CrearContexto => self.crear_contexto().map(Respuesta::Id),
            OrdenAcelerador::DestruirContexto { contexto } => self.destruir_contexto(contexto).map(|()| Respuesta::Hecho),
            OrdenAcelerador::Reservar { contexto, bytes } => self.reservar(contexto, bytes, ZonaAcelerador::General),
            OrdenAcelerador::ReservarEn { contexto, bytes, zona } => self.reservar(contexto, bytes, zona),
            OrdenAcelerador::Liberar { contexto, bufer } => self.liberar(contexto, bufer).map(|()| Respuesta::Hecho),
            OrdenAcelerador::CrearCola { contexto, prioridad } => self.crear_cola(contexto, prioridad).map(Respuesta::Id),
            OrdenAcelerador::DestruirCola { contexto, cola } => {
                self.cancelar(contexto, cola, "la cola se destruyó")?;
                if self.contextos.get(&contexto).and_then(|c| c.colas.get(&cola)).is_some_and(|q| q.registrada) {
                    self.despabilar()?;
                }
                self.quitar_cola(contexto, cola);
                Ok(Respuesta::Hecho)
            }
            OrdenAcelerador::Enviar { contexto, cola, bufer, desplazamiento, largo } => {
                self.enviar(contexto, cola, bufer, desplazamiento, largo).map(Respuesta::Secuencia)
            }
            OrdenAcelerador::Cancelar { contexto, cola } => {
                self.cancelar(contexto, cola, "cancelado").map(|()| Respuesta::Hecho)
            }
            OrdenAcelerador::CrearContextoColumnas { .. }
            | OrdenAcelerador::ConfigurarUnidad { .. }
            | OrdenAcelerador::Ejecutar { .. } => {
                Err(Fallo::no_soportado("columnas y unidades de cómputo: la NPU de Intel se manda con Enviar"))
            }
        }
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Vec<Suceso> {
        if numero == AVISO_IRQ {
            self.interrupcion();
            if let Err(f) = self.vectores.confirmar(0) {
                self.fallo_novedad(format!("{}", f));
            }
        }
        core::mem::take(&mut self.sucesos)
    }

    fn proximo_plazo(&self) -> i64 {
        if !self.sucesos.is_empty() {
            return 0;
        }
        match self.estado {
            Estado::Lista if self.trabajos() > 0 => self.plazo_latido,
            Estado::Lista => self.plazo_ocio,
            _ => i64::MAX,
        }
    }

    fn vencer(&mut self) -> Vec<Suceso> {
        let ahora = monotonico();
        if matches!(self.estado, Estado::Lista) {
            if self.trabajos() > 0 {
                if ahora >= self.plazo_latido {
                    self.vigilar();
                }
            } else if ahora >= self.plazo_ocio {
                if let Err(f) = self.dormir() {
                    self.diario.avisar(format!("{}", f));
                }
                self.recoger();
            }
        }
        core::mem::take(&mut self.sucesos)
    }
}

impl Drop for Npu {
    fn drop(&mut self) {
        // Quieta y sin DMA antes de que se suelte su memoria.
        if !self.ausente() {
            if matches!(self.estado, Estado::Lista) {
                self.parar();
            }
            if let Err(e) = self.aparato.bus_maestro(false) {
                self.diario.avisar(format!("AparatoBusMaestro: {} ({:?})", e.nombre(), e));
            }
        }
    }
}
