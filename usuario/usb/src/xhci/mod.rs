//! Controlador xHCI (USB 2 y USB 3) en modo usuario.
//!
//! Un `Controlador` es una función PCI xHCI entregada por el administrador de
//! aparatos. Arma por DMA (con la IOMMU) el DCBAA, los scratchpads, el anillo
//! de órdenes y el anillo de eventos del interruptor 0 (interrupción MSI-X, MSI
//! o INTx; sin ninguna, se sondea), atiende los puertos raíz, enumera lo que se
//! conecta y entrega cada aparato a las clases (`clases`).
//!
//! Todo corre en el hilo del servicio. Las órdenes y las transferencias de
//! control de la enumeración son bloqueantes: mientras esperan sondean el
//! anillo de eventos (`procesar_eventos`), que solo anota resultados; nada de
//! lo que llega se entrega a las clases dentro de una espera, sino después,
//! desde `servir`.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{Ordering, fence};

use biblioteca as nv;
use nv::interfaz::{ModoInterrupcion, mapeo};
use nv::manija::Interrupcion;
use nv::tiempo::{Duracion, Instante};
use nv::{Aparato, Memoria, Puerto};
use usb::EventoUsb;

use crate::clases::{Clase, Completada, InfoDispositivo, Manejador};
use crate::descriptores::{ConfiguracionUsb, DescAparato, EndpointUsb, TipoTransferencia};
use crate::dma::{Bloque, PAGINA, PoolDma};
use crate::error::{Causa, ConLugar, ErrorUsb, R};
use crate::hub::Hub;

pub mod anillo;
mod ctxclase;
pub mod enumeracion;
mod puertos;
pub mod regs;
pub mod reanudar;
mod transferencias;

use anillo::{Anillo, AnilloEventos, Trb};
use regs::{cmd, crcr, hcc1, iman, portsc, sts, trb};

/// TRB de cada anillo de órdenes y de eventos.
const TRB_ANILLO_GRANDE: usize = 256;
/// Cada cuánto se leen los registros de estado aunque no haya eventos ni
/// interrupción: así se nota un controlador que dejó de responder.
const REVISION_ESTADO: Duracion = Duracion::desde_ms(10);

/// Acceso a los registros mapeados del controlador.
pub struct Mmio {
    base: usize,
    largo: usize,
}

impl Mmio {
    pub fn leer32(&self, desplazamiento: usize) -> u32 {
        if desplazamiento + 4 > self.largo {
            return u32::MAX;
        }
        // SEGURIDAD: la dirección está dentro del BAR mapeado de este proceso y
        // alineada a 4 (los desplazamientos son múltiplos de 4); el acceso a
        // registros va siempre volátil.
        unsafe { core::ptr::read_volatile((self.base + desplazamiento) as *const u32) }
    }

    pub fn escribir32(&self, desplazamiento: usize, valor: u32) {
        if desplazamiento + 4 > self.largo {
            return;
        }
        // SEGURIDAD: igual que `leer32`.
        unsafe { core::ptr::write_volatile((self.base + desplazamiento) as *mut u32, valor) };
    }

    pub fn leer8(&self, desplazamiento: usize) -> u8 {
        if desplazamiento + 1 > self.largo {
            return u8::MAX;
        }
        // SEGURIDAD: igual que `leer32`, de un byte.
        unsafe { core::ptr::read_volatile((self.base + desplazamiento) as *const u8) }
    }

    pub fn leer16(&self, desplazamiento: usize) -> u16 {
        if desplazamiento + 2 > self.largo {
            return u16::MAX;
        }
        // SEGURIDAD: igual que `leer32`, alineada a 2.
        unsafe { core::ptr::read_volatile((self.base + desplazamiento) as *const u16) }
    }

    pub fn leer64(&self, desplazamiento: usize) -> u64 {
        u64::from(self.leer32(desplazamiento)) | (u64::from(self.leer32(desplazamiento + 4)) << 32)
    }

    /// Los registros de 64 bits se escriben en dos mitades, la baja primero.
    pub fn escribir64(&self, desplazamiento: usize, valor: u64) {
        self.escribir32(desplazamiento, valor as u32);
        self.escribir32(desplazamiento + 4, (valor >> 32) as u32);
    }
}

/// Un grupo de puertos de un protocolo (capacidad «Supported Protocol»).
#[derive(Clone, Debug, Default)]
pub struct Protocolo {
    pub mayor: u8,
    pub menor: u8,
    /// Primer puerto (se numeran desde 1) y cuántos.
    pub primer_puerto: u8,
    pub cantidad: u8,
    pub tipo_ranura: u8,
    /// Velocidades definidas: (identificador, bits por segundo).
    pub velocidades: Vec<(u8, u64)>,
}

/// Un puerto raíz.
#[derive(Clone, Debug)]
pub struct PuertoRaiz {
    pub numero: u8,
    pub usb3: bool,
    pub protocolo: usize,
    /// Ranura del aparato conectado.
    pub dispositivo: Option<u8>,
}

/// Una transferencia en vuelo.
pub struct Td {
    /// Número propio del controlador.
    pub id: u64,
    /// Lo que se entrega como `Completada::id`.
    pub etiqueta: u64,
    pub primero: usize,
    pub cantidad: usize,
    pub ultimo: usize,
    pub datos: Option<Bloque>,
    pub largo: usize,
    pub entrada: bool,
    pub residuo: Option<u32>,
    pub periodica: bool,
}

/// Las transferencias periódicas armadas en un endpoint, una por búfer.
pub struct Periodica {
    pub buferes: Vec<Bloque>,
    pub largo: usize,
}

/// Un endpoint con anillo.
pub struct Endpoint {
    pub dci: u8,
    /// `bEndpointAddress` (0x00 para el endpoint 0 de control).
    pub direccion: u8,
    pub tipo: TipoTransferencia,
    pub entrada: bool,
    pub mps: u16,
    /// Con qué se configuró (`None` en el endpoint 0).
    pub descriptor: Option<EndpointUsb>,
    pub anillo: Anillo,
    pub tds: VecDeque<Td>,
    pub periodica: Option<Periodica>,
    pub errores: u8,
    pub detenido: bool,
}

/// Un manejador de clase con lo que atiende.
pub struct ManejadorActivo {
    /// `None` mientras se lo está llamando.
    pub objeto: Option<Box<dyn Manejador>>,
    pub nombre: String,
    /// Endpoints (DCI) que usa.
    pub endpoints: Vec<u8>,
    /// Interfaces que atiende.
    pub interfaces: Vec<u8>,
}

/// Un aparato USB direccionado por una ranura.
pub struct Dispositivo {
    pub ranura: u8,
    pub info: InfoDispositivo,
    pub desc: DescAparato,
    /// Velocidad como la dice el puerto (identificador de velocidad de xHCI).
    pub velocidad_raw: u8,
    pub ruta: u32,
    pub puerto_raiz: u8,
    /// 1 si cuelga de un puerto raíz, 2 si de un concentrador de ese puerto…
    pub nivel: u8,
    pub padre: Option<u8>,
    /// Puerto del concentrador (o puerto raíz) donde está.
    pub puerto_padre: u8,
    /// Concentrador de alta velocidad con el traductor de transacciones y su
    /// puerto, para aparatos de baja y plena velocidad.
    pub tt: Option<(u8, u8)>,
    pub ctx_salida: Bloque,
    pub ctx_entrada: Bloque,
    pub eps: Vec<Option<Endpoint>>,
    pub config: Option<ConfiguracionUsb>,
    pub direccionado: bool,
    pub configurado: bool,
    pub manejadores: Vec<ManejadorActivo>,
    pub hub: Option<Hub>,
}

/// Una transferencia terminada, a la espera de entregarse.
pub struct CompletadaRanura {
    pub ranura: u8,
    pub dci: u8,
    pub completada: Completada,
}

/// Resultado de una orden.
#[derive(Clone, Copy, Debug)]
pub struct ResultadoCmd {
    pub codigo: u8,
    pub ranura: u8,
    pub parametro: u32,
}

/// Un controlador xHCI.
pub struct Controlador {
    pub indice: usize,
    /// Nombre en el administrador de aparatos (`usb0`).
    pub nombre: String,
    pub pci_fabricante: u16,
    pub pci_aparato: u16,
    pub pci_direccion: u32,
    pub aparato: Aparato,
    pub mmio: Mmio,
    mapa_bar: (usize, usize),
    _bar: Memoria,
    pub pool: PoolDma,
    pub op: usize,
    rt: usize,
    db: usize,
    pub max_ranuras: u8,
    pub max_puertos: u8,
    pub ctx64: bool,
    pub tam_pagina: usize,
    pub version: u16,
    pub protocolos: Vec<Protocolo>,
    pub puertos: Vec<PuertoRaiz>,
    dcbaa: Bloque,
    scratch: Vec<Bloque>,
    cmd: Anillo,
    eventos: AnilloEventos,
    interrupcion: Option<Interrupcion>,
    pub modo_interrupcion: &'static str,
    pub ranuras: Vec<Option<Dispositivo>>,
    cmd_bus: u64,
    resultado_cmd: Option<ResultadoCmd>,
    pub cambios_puertos: VecDeque<u8>,
    pub completadas: VecDeque<CompletadaRanura>,
    /// Endpoints detenidos por un error que esperan su recuperación.
    pub recuperar: Vec<(u8, u8)>,
    /// Eventos para los suscriptores.
    pub salida: Vec<EventoUsb>,
    pub clases: Vec<Box<dyn Clase>>,
    /// Sube con cada conexión o desconexión.
    pub generacion: u64,
    pub muerto: bool,
    pub en_marcha: bool,
    pub siguiente_td: u64,
    /// Una interrupción llegó desde la última vez que se sirvió.
    pub interrupcion_pendiente: bool,
    /// Cuándo toca leer los registros de estado (`REVISION_ESTADO`).
    pub revisar_en: Instante,
    /// Otra manija del puerto del servicio: los manejadores de clase observan
    /// por ella sus canales (`ContextoClase::observar`).
    pub puerto_servicio: Puerto,
}

/// Duerme `us` microsegundos.
pub fn pausa_us(us: u64) {
    nv::hilo::dormir_ns(us * 1_000);
}

/// Duerme `ms` milisegundos.
pub fn pausa_ms(ms: u64) {
    nv::hilo::dormir(Duracion::desde_ms(ms));
}

impl Controlador {
    /// Arma el controlador y lo deja corriendo, con los puertos conectados
    /// anotados para atenderlos.
    pub fn iniciar(
        indice: usize,
        nombre: String,
        pci: (u16, u16, u32),
        aparato: Aparato,
        puerto: &Puerto,
        clave: u64,
    ) -> R<Controlador> {
        let (bar, tamano) = aparato.bar(0).en("AparatoBar(0)")?;
        let bar = bar.ok_or_else(|| ErrorUsb::nuevo("el BAR 0 no es de memoria", Causa::NoSoportado))?;
        let largo = (tamano as usize).next_multiple_of(PAGINA).clamp(PAGINA, 16 << 20);
        let base = nv::memoria::mapear(&bar, 0, largo, mapeo::LEER | mapeo::ESCRIBIR).en("EspacioMapear(BAR 0)")?;
        let mmio = Mmio { base, largo };

        let longitud = usize::from(mmio.leer8(regs::CAP_LONGITUD));
        let version = mmio.leer16(regs::CAP_VERSION);
        let hcs1 = mmio.leer32(regs::CAP_HCS1);
        let hcs2 = mmio.leer32(regs::CAP_HCS2);
        let hcc = mmio.leer32(regs::CAP_HCC1);
        if longitud < 0x10 || version == 0xffff || hcs1 == u32::MAX {
            return Err(ErrorUsb::nuevo(
                format!("registros de capacidad ilegibles (largo {:#x}, versión {:#06x}, HCSPARAMS1 {:#x})", longitud, version, hcs1),
                Causa::Muerto,
            ));
        }
        let max_ranuras = (hcs1 & 0xff) as u8;
        let max_puertos = (hcs1 >> 24) as u8;
        let scratchpads = (((hcs2 >> 21) & 0x1f) << 5 | ((hcs2 >> 27) & 0x1f)) as usize;
        let ctx64 = hcc & hcc1::CSZ != 0;
        let op = longitud;
        let db = (mmio.leer32(regs::CAP_DBOFF) & !3) as usize;
        let rt = (mmio.leer32(regs::CAP_RTSOFF) & !0x1f) as usize;
        let paginas = mmio.leer32(op + regs::OP_PAGINA);
        let tam_pagina = if paginas == 0 { PAGINA } else { 1usize << (12 + paginas.trailing_zeros()) };
        let protocolos = leer_protocolos(&mmio, ((hcc >> hcc1::XECP_DESPLAZAMIENTO) & 0xffff) as usize);
        let mut puertos = Vec::new();
        for (p, proto) in protocolos.iter().enumerate() {
            for k in 0..proto.cantidad {
                let numero = proto.primer_puerto.saturating_add(k);
                if numero >= 1 && numero <= max_puertos {
                    puertos.push(PuertoRaiz { numero, usb3: proto.mayor >= 3, protocolo: p, dispositivo: None });
                }
            }
        }
        if puertos.is_empty() {
            for numero in 1..=max_puertos {
                puertos.push(PuertoRaiz { numero, usb3: false, protocolo: usize::MAX, dispositivo: None });
            }
        }
        puertos.sort_by_key(|p| p.numero);
        crate::nota!(
            "{}: xHCI {:x}.{:02x} en {:04x}:{:04x}; {} puertos, {} ranuras, {} scratchpads, contextos de {} bytes, página de {} bytes, {} protocolos",
            nombre,
            version >> 8,
            version & 0xff,
            pci.0,
            pci.1,
            max_puertos,
            max_ranuras,
            scratchpads,
            if ctx64 { 64 } else { 32 },
            tam_pagina,
            protocolos.len()
        );
        for p in &protocolos {
            crate::nota!(
                "{}: protocolo USB {}.{:x} en los puertos {}..{} (tipo de ranura {}, {} velocidades propias)",
                nombre,
                p.mayor,
                p.menor,
                p.primer_puerto,
                u16::from(p.primer_puerto) + u16::from(p.cantidad).saturating_sub(1),
                p.tipo_ranura,
                p.velocidades.len()
            );
        }

        let dominio = aparato.dominio_dma().en("AparatoDominioDma")?;
        let mut pool = PoolDma::nuevo(dominio)?;
        let dcbaa = pool.reservar(PAGINA, PAGINA).map_err(|e| e.en("DCBAA"))?;
        let mut scratch = Vec::new();
        if scratchpads > 0 {
            let tabla = pool.reservar(scratchpads * 8, PAGINA).map_err(|e| e.en("tabla de scratchpads"))?;
            for i in 0..scratchpads {
                let pagina = pool.reservar(tam_pagina, tam_pagina).map_err(|e| e.en(&format!("scratchpad {}", i)))?;
                tabla.escribir64(i * 8, pagina.bus);
                scratch.push(pagina);
            }
            dcbaa.escribir64(0, tabla.bus);
            scratch.push(tabla);
        }
        let cmd_anillo = Anillo::nuevo(&mut pool, TRB_ANILLO_GRANDE).map_err(|e| e.en("anillo de órdenes"))?;
        let eventos = AnilloEventos::nuevo(&mut pool, TRB_ANILLO_GRANDE).map_err(|e| e.en("anillo de eventos"))?;

        let puerto_servicio = Puerto::desde_manija(puerto.duplicar_igual().en("ObjetoDuplicar (puerto del servicio)")?);
        let mut c = Controlador {
            indice,
            nombre,
            pci_fabricante: pci.0,
            pci_aparato: pci.1,
            pci_direccion: pci.2,
            aparato,
            mmio,
            mapa_bar: (base, largo),
            _bar: bar,
            pool,
            op,
            rt,
            db,
            max_ranuras,
            max_puertos,
            ctx64,
            tam_pagina,
            version,
            protocolos,
            puertos,
            dcbaa,
            scratch,
            cmd: cmd_anillo,
            eventos,
            interrupcion: None,
            modo_interrupcion: "sin interrupciones (se sondea)",
            ranuras: (0..=usize::from(max_ranuras)).map(|_| None).collect(),
            cmd_bus: 0,
            resultado_cmd: None,
            cambios_puertos: VecDeque::new(),
            completadas: VecDeque::new(),
            recuperar: Vec::new(),
            salida: Vec::new(),
            clases: crate::clases::registro(),
            generacion: 0,
            muerto: false,
            en_marcha: false,
            siguiente_td: 1,
            interrupcion_pendiente: false,
            revisar_en: Instante::desde_ns(0),
            puerto_servicio,
        };
        c.reiniciar()?;
        c.programar(puerto, clave)?;
        c.arrancar()?;
        Ok(c)
    }

    // --- Acceso a registros ------------------------------------------------------------

    fn leer_op(&self, registro: usize) -> u32 {
        self.mmio.leer32(self.op + registro)
    }

    fn escribir_op(&self, registro: usize, valor: u32) {
        self.mmio.escribir32(self.op + registro, valor);
    }

    pub fn leer_puerto(&self, numero: u8) -> u32 {
        self.mmio.leer32(self.op + regs::OP_PUERTOS + usize::from(numero - 1) * regs::PUERTO_TAMANO)
    }

    pub fn escribir_puerto(&self, numero: u8, valor: u32) {
        self.mmio.escribir32(self.op + regs::OP_PUERTOS + usize::from(numero - 1) * regs::PUERTO_TAMANO, valor);
    }

    fn registro_interruptor(&self, registro: usize) -> usize {
        self.rt + regs::interruptor(0) + registro
    }

    /// Toca el timbre de la ranura (0 = órdenes) con el destino.
    pub fn timbre(&self, ranura: u8, destino: u32) {
        fence(Ordering::SeqCst);
        self.mmio.escribir32(self.db + 4 * usize::from(ranura), destino);
    }

    /// Espera a que `(registro & mascara) == valor`, hasta `ms` milisegundos.
    fn esperar_bits(&self, registro: usize, mascara: u32, valor: u32, ms: u64, que: &str) -> R<()> {
        let limite = Instante::ahora().mas(Duracion::desde_ms(ms));
        loop {
            let v = self.leer_op(registro);
            if v == u32::MAX {
                return Err(ErrorUsb::nuevo(format!("{}: el registro lee todo unos", que), Causa::Muerto));
            }
            if v & mascara == valor {
                return Ok(());
            }
            if limite.vencido() {
                return Err(ErrorUsb::plazo(format!("{} (registro {:#x} = {:#x}, se esperaba {:#x} en {:#x})", que, registro, v, valor, mascara)));
            }
            pausa_us(200);
        }
    }

    // --- Arranque ----------------------------------------------------------------------

    /// Detiene y reinicia el controlador.
    fn reiniciar(&mut self) -> R<()> {
        self.esperar_bits(regs::OP_STS, sts::NO_LISTO, 0, 1000, "esperar que el controlador esté listo").map_err(|e| e.en("antes de detenerlo"))?;
        let orden = self.leer_op(regs::OP_CMD);
        if orden & cmd::EJECUTAR != 0 {
            self.escribir_op(regs::OP_CMD, orden & !(cmd::EJECUTAR | cmd::INTE | cmd::HSEE));
        }
        self.esperar_bits(regs::OP_STS, sts::DETENIDO, sts::DETENIDO, 500, "esperar que se detenga")?;
        self.escribir_op(regs::OP_CMD, cmd::REINICIO);
        self.esperar_bits(regs::OP_CMD, cmd::REINICIO, 0, 2000, "reinicio del controlador (HCRST)")?;
        self.esperar_bits(regs::OP_STS, sts::NO_LISTO, 0, 2000, "esperar que esté listo tras el reinicio")?;
        Ok(())
    }

    /// Escribe los registros con lo que se armó.
    fn programar(&mut self, puerto: &Puerto, clave: u64) -> R<()> {
        let ranuras = u32::from(self.max_ranuras.min(255));
        self.escribir_op(regs::OP_CONFIG, ranuras);
        self.mmio.escribir64(self.op + regs::OP_DCBAAP, self.dcbaa.bus);
        self.mmio.escribir64(self.op + regs::OP_CRCR, self.cmd.bus_de(0) | crcr::CICLO);
        let i = self.rt + regs::interruptor(0);
        self.mmio.escribir32(i + regs::INT_IMOD, 0);
        self.mmio.escribir32(i + regs::INT_ERSTSZ, 1);
        self.mmio.escribir64(i + regs::INT_ERDP, self.eventos.segmento.bus);
        self.mmio.escribir64(i + regs::INT_ERSTBA, self.eventos.tabla.bus);

        self.pedir_interrupcion(puerto, clave);
        Ok(())
    }

    /// Pide la mejor interrupción que dé el aparato (MSI-X, MSI o INTx) y la
    /// vincula al puerto con `clave`; sin ninguna, el controlador se sondea.
    /// Suelta antes la que tuviera (el aparato la pierde al dormir o hibernar).
    fn pedir_interrupcion(&mut self, puerto: &Puerto, clave: u64) {
        self.interrupcion = None;
        self.modo_interrupcion = "sin interrupciones (se sondea)";
        let mut errores: Vec<String> = Vec::new();
        for (modo, nombre) in [(ModoInterrupcion::MsiX, "MSI-X"), (ModoInterrupcion::Msi, "MSI"), (ModoInterrupcion::Linea, "INTx")] {
            let vectores = match self.aparato.capacidad_interrupciones(modo) {
                Ok(n) => n,
                Err(e) => {
                    errores.push(format!("{}: capacidad {} ({:?})", nombre, e.nombre(), e));
                    continue;
                }
            };
            if vectores == 0 {
                continue;
            }
            match self.aparato.interrupcion(modo, 0) {
                Ok(interrupcion) => match interrupcion.vincular(puerto, clave) {
                    Ok(()) => {
                        self.interrupcion = Some(interrupcion);
                        self.modo_interrupcion = nombre;
                        break;
                    }
                    Err(e) => errores.push(format!("{}: vincular {} ({:?})", nombre, e.nombre(), e)),
                },
                Err(e) => errores.push(format!("{}: AparatoInterrupcion {} ({:?})", nombre, e.nombre(), e)),
            }
        }
        for e in &errores {
            crate::nota!("{}: interrupción no disponible: {}", self.nombre, e);
        }
        crate::nota!("{}: interrupciones por {}", self.nombre, self.modo_interrupcion);
    }

    /// Enciende el bus maestro y pone a correr el controlador.
    fn arrancar(&mut self) -> R<()> {
        self.aparato.bus_maestro(true).en("AparatoBusMaestro(true)")?;
        let i = self.rt + regs::interruptor(0);
        let con_interrupcion = self.interrupcion.is_some();
        self.mmio.escribir32(i + regs::INT_IMAN, iman::PENDIENTE | if con_interrupcion { iman::HABILITADA } else { 0 });
        let mut orden = cmd::EJECUTAR | cmd::HSEE;
        if con_interrupcion {
            orden |= cmd::INTE;
        }
        self.escribir_op(regs::OP_CMD, orden);
        self.esperar_bits(regs::OP_STS, sts::DETENIDO, 0, 500, "esperar que corra")?;
        self.en_marcha = true;
        // Energía de los puertos y anotación de los que ya tienen algo.
        let mut encendidos = false;
        for k in 0..self.puertos.len() {
            let numero = self.puertos[k].numero;
            let valor = self.leer_puerto(numero);
            if valor & portsc::ENERGIA == 0 {
                self.escribir_puerto(numero, (valor & portsc::NEUTRO) | portsc::ENERGIA);
                encendidos = true;
            }
        }
        if encendidos {
            pausa_ms(100);
        }
        // Un cambio de conexión que el controlador no avise: se barren todos.
        for k in 0..self.puertos.len() {
            let numero = self.puertos[k].numero;
            let valor = self.leer_puerto(numero);
            if valor & (portsc::CONECTADO | portsc::CAMBIO_CONEXION) != 0 && !self.cambios_puertos.contains(&numero) {
                self.cambios_puertos.push_back(numero);
            }
        }
        self.procesar_eventos();
        Ok(())
    }

    // --- Eventos -----------------------------------------------------------------------

    /// El controlador dejó de responder o avisó un error del sistema.
    fn revisar_estado(&mut self, estado: u32) {
        // Un controlador que se detuvo sin que se le pidiera (`en_marcha` sigue
        // en alto) es uno que se reinició: lo que está en vuelo no vale. Si el
        // servicio recibe `REANUDADO`, `reanudar` lo vuelve a tomar.
        let detenido = estado != u32::MAX && estado & sts::DETENIDO != 0;
        if estado == u32::MAX || detenido || estado & (sts::ERROR_SISTEMA | sts::ERROR_CONTROLADOR) != 0 {
            if !self.muerto {
                crate::error!(
                    "{}: el controlador falló (USBSTS {:#010x}: {}{}{}{}); se deja de atender hasta reanudarlo",
                    self.nombre,
                    estado,
                    if estado == u32::MAX { "lee todo unos, ya no está " } else { "" },
                    if detenido { "detenido sin que se le pidiera (¿se reinició al dormir o hibernar?) " } else { "" },
                    if estado & sts::ERROR_SISTEMA != 0 { "error del sistema " } else { "" },
                    if estado & sts::ERROR_CONTROLADOR != 0 { "error del controlador" } else { "" }
                );
            }
            self.muerto = true;
        }
    }

    /// Saca todos los eventos del anillo y anota lo que dicen. Devuelve cuántos.
    /// Los eventos se ven en memoria: los registros, que cuestan cerca de un
    /// microsegundo cada uno, solo se tocan si hay alguno, si llegó una
    /// interrupción o cada `REVISION_ESTADO`.
    pub fn procesar_eventos(&mut self) -> usize {
        if !self.en_marcha || self.muerto {
            return 0;
        }
        let ahora = Instante::ahora();
        if !self.interrupcion_pendiente && ahora < self.revisar_en && !self.eventos.hay() {
            return 0;
        }
        self.revisar_en = ahora.mas(REVISION_ESTADO);
        let estado = self.leer_op(regs::OP_STS);
        self.revisar_estado(estado);
        if self.muerto {
            return 0;
        }
        if estado & sts::EINT != 0 {
            self.escribir_op(regs::OP_STS, sts::EINT);
        }
        let registro_iman = self.registro_interruptor(regs::INT_IMAN);
        let valor = self.mmio.leer32(registro_iman);
        if valor & iman::PENDIENTE != 0 {
            self.mmio.escribir32(registro_iman, valor);
        }
        let mut cuantos = 0;
        while let Some(t) = self.eventos.siguiente() {
            cuantos += 1;
            self.evento(t);
            if cuantos > 4096 {
                break;
            }
        }
        if cuantos > 0 {
            let erdp = self.eventos.deq_bus() | regs::ERDP_EHB;
            self.mmio.escribir64(self.registro_interruptor(regs::INT_ERDP), erdp);
        }
        cuantos
    }

    fn evento(&mut self, t: Trb) {
        match t.tipo() {
            regs::trb::EVENTO_COMANDO => {
                if t.parametro == self.cmd_bus {
                    self.resultado_cmd = Some(ResultadoCmd {
                        codigo: t.codigo(),
                        ranura: t.ranura(),
                        parametro: t.estado & 0xff_ffff,
                    });
                } else {
                    crate::nota!(
                        "{}: evento de orden que no es la última ({:#x}, código {})",
                        self.nombre,
                        t.parametro,
                        t.codigo()
                    );
                }
            }
            regs::trb::EVENTO_PUERTO => {
                let numero = (t.parametro >> 24) as u8;
                if numero >= 1 && numero <= self.max_puertos && !self.cambios_puertos.contains(&numero) {
                    self.cambios_puertos.push_back(numero);
                }
            }
            regs::trb::EVENTO_TRANSFERENCIA => self.evento_transferencia(t),
            regs::trb::EVENTO_ANFITRION => {
                crate::nota!("{}: evento del anfitrión, código {} ({})", self.nombre, t.codigo(), regs::nombre_codigo(t.codigo()));
            }
            _ => {}
        }
    }

    // --- Órdenes -----------------------------------------------------------------------

    /// Manda una orden y espera su resultado (3 s como mucho).
    pub fn comando(&mut self, que: &str, tipo: u32, parametro: u64, estado: u32, extra: u32) -> R<ResultadoCmd> {
        if self.muerto {
            return Err(ErrorUsb::nuevo(que, Causa::Muerto));
        }
        let t = Trb { parametro, estado, control: trb::tipo(tipo) | extra };
        let indice = self.cmd.encolar(&[t]);
        self.cmd_bus = self.cmd.bus_de(indice);
        self.resultado_cmd = None;
        self.timbre(0, 0);
        let limite = Instante::ahora().mas(Duracion::desde_ms(3000));
        loop {
            self.procesar_eventos();
            if let Some(r) = self.resultado_cmd.take() {
                return Ok(r);
            }
            if self.muerto {
                return Err(ErrorUsb::nuevo(que, Causa::Muerto));
            }
            if limite.vencido() {
                self.abortar_comando();
                return Err(ErrorUsb::plazo(format!("{} (la orden no terminó en 3 s)", que)));
            }
            pausa_us(100);
        }
    }

    /// Como `comando`, y un código que no sea éxito es un error.
    pub fn comando_ok(&mut self, que: &str, tipo: u32, parametro: u64, estado: u32, extra: u32) -> R<ResultadoCmd> {
        let r = self.comando(que, tipo, parametro, estado, extra)?;
        if r.codigo != regs::codigo::EXITO {
            return Err(ErrorUsb::codigo(que, r.codigo));
        }
        Ok(r)
    }

    /// Aborta la orden en curso y deja el anillo de órdenes listo otra vez.
    fn abortar_comando(&mut self) {
        let registro = self.op + regs::OP_CRCR;
        self.mmio.escribir64(registro, crcr::ABORTAR);
        let limite = Instante::ahora().mas(Duracion::desde_ms(500));
        while self.mmio.leer64(registro) & crcr::CORRIENDO != 0 && !limite.vencido() {
            pausa_us(200);
        }
        self.procesar_eventos();
        self.resultado_cmd = None;
        if self.mmio.leer64(registro) & crcr::CORRIENDO == 0 {
            self.mmio.escribir64(registro, self.cmd.deq_actual());
        } else {
            crate::error!("{}: el anillo de órdenes no se detuvo tras abortar; el controlador se da por perdido", self.nombre);
            self.muerto = true;
        }
    }

    // --- Utilidades --------------------------------------------------------------------

    /// Identificador de aparato del árbol (`EntradaUsb::id`).
    pub fn id_de(&self, ranura: u8) -> u32 {
        ((self.indice as u32) << 8) | u32::from(ranura)
    }

    /// Identificador del controlador en el árbol.
    pub fn id_controlador(&self) -> u32 {
        0x8000_0000 | self.indice as u32
    }

    /// Número que el controlador entrega a cada transferencia armada.
    pub fn nuevo_td(&mut self) -> u64 {
        let id = self.siguiente_td;
        self.siguiente_td += 1;
        id
    }

    /// Velocidad (`usb::velocidad`) de un puerto según su identificador.
    pub fn velocidad_de(&self, puerto: u8, identificador: u8) -> u8 {
        let proto = self
            .puertos
            .iter()
            .find(|p| p.numero == puerto)
            .and_then(|p| self.protocolos.get(p.protocolo));
        if let Some(p) = proto
            && let Some(&(_, bps)) = p.velocidades.iter().find(|(id, _)| *id == identificador)
        {
            return match bps {
                0..=2_000_000 => usb::velocidad::BAJA,
                2_000_001..=13_000_000 => usb::velocidad::PLENA,
                13_000_001..=500_000_000 => usb::velocidad::ALTA,
                500_000_001..=6_000_000_000 => usb::velocidad::SUPER,
                _ => usb::velocidad::SUPER_PLUS,
            };
        }
        match identificador {
            1 => usb::velocidad::PLENA,
            2 => usb::velocidad::BAJA,
            3 => usb::velocidad::ALTA,
            4 => usb::velocidad::SUPER,
            0 => usb::velocidad::DESCONOCIDA,
            _ => usb::velocidad::SUPER_PLUS,
        }
    }

    /// Apaga el controlador: lo detiene y le quita el bus maestro, para que
    /// no siga con DMA cuando se suelte su memoria.
    pub fn detener(&mut self) {
        if !self.en_marcha {
            return;
        }
        let orden = self.leer_op(regs::OP_CMD);
        self.escribir_op(regs::OP_CMD, orden & !(cmd::EJECUTAR | cmd::INTE | cmd::HSEE));
        let _ = self.esperar_bits(regs::OP_STS, sts::DETENIDO, sts::DETENIDO, 500, "detener el controlador");
        let _ = self.aparato.bus_maestro(false);
        self.en_marcha = false;
    }
}

impl Drop for Controlador {
    fn drop(&mut self) {
        self.detener();
        // SEGURIDAD: es el mapeo del BAR de este valor; el controlador ya está
        // detenido y nada vivo apunta a sus registros.
        let _ = unsafe { nv::memoria::desmapear(self.mapa_bar.0, self.mapa_bar.1) };
        let _ = (&self.dcbaa, &self.scratch);
    }
}

/// Recorre las capacidades extendidas y junta los protocolos soportados.
fn leer_protocolos(mmio: &Mmio, inicio_dwords: usize) -> Vec<Protocolo> {
    let mut protocolos = Vec::new();
    if inicio_dwords == 0 {
        return protocolos;
    }
    let mut posicion = inicio_dwords * 4;
    for _ in 0..64 {
        let cabecera = mmio.leer32(posicion);
        if cabecera == u32::MAX || cabecera == 0 {
            break;
        }
        if cabecera & 0xff == 2 {
            let tercero = mmio.leer32(posicion + 8);
            let cuarto = mmio.leer32(posicion + 12);
            let mut p = Protocolo {
                mayor: (cabecera >> 24) as u8,
                menor: ((cabecera >> 16) & 0xff) as u8,
                primer_puerto: (tercero & 0xff) as u8,
                cantidad: ((tercero >> 8) & 0xff) as u8,
                tipo_ranura: (cuarto & 0x1f) as u8,
                velocidades: Vec::new(),
            };
            let definiciones = (tercero >> 28) & 0xf;
            for k in 0..definiciones as usize {
                let v = mmio.leer32(posicion + 16 + 4 * k);
                let exponente = (v >> 4) & 3;
                let mantisa = u64::from(v >> 16);
                let bps = mantisa * 1000u64.pow(exponente);
                p.velocidades.push(((v & 0xf) as u8, bps));
            }
            protocolos.push(p);
        }
        let siguiente = ((cabecera >> 8) & 0xff) as usize;
        if siguiente == 0 {
            break;
        }
        posicion += siguiente * 4;
    }
    protocolos
}
